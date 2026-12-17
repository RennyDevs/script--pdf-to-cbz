use anyhow::{Context, Result};
use clap::Parser;
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::page::Page;
use hayro::hayro_syntax::{DecryptionError, Pdf};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{render, PixmapSettings, RenderCache, RenderSettings};
use image::codecs::jpeg::JpegEncoder;
use image::ExtendedColorType;
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use rayon::iter::{
    IndexedParallelIterator, IntoParallelIterator, IntoParallelRefIterator, ParallelIterator,
};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;
use zip::write::FileOptions;

fn render_page<'a>(
    index: usize,
    page: &'a Page<'a>,
    cache: &RenderCache<'a>,
    interpreter_settings: &InterpreterSettings,
    render_settings: &RenderSettings,
    pixmap_settings: &PixmapSettings,
    quality: u8,
    invert: bool,
    invert_pages: &HashSet<usize>,
    invert_threshold: f32,
    grayscale: bool,
    threshold: Option<u8>,
    brightness: f32,
    contrast: f32,
    gamma: f32,
    progress: Option<&ProgressBar>,
) -> Result<(String, Vec<u8>)> {
    let pixmap = render(
        page,
        cache,
        interpreter_settings,
        render_settings,
        pixmap_settings,
    );
    let mut rgb: Vec<u8> = pixmap
        .data_as_u8_slice()
        .chunks_exact(4)
        .flat_map(|pixel| pixel[..3].iter().copied())
        .collect();

    // Filtros de calidad de imagen (aplicados antes de la inversión).
    if grayscale {
        to_grayscale(&mut rgb);
    }
    if brightness != 0.0 || contrast != 1.0 || gamma != 1.0 {
        adjust_brightness_contrast_gamma(&mut rgb, brightness, contrast, gamma);
    }
    if let Some(t) = threshold {
        binarize(&mut rgb, t);
    }

    let page_number = index + 1;
    let should_invert = invert
        && (invert_pages.is_empty() || invert_pages.contains(&page_number))
        && meets_threshold(&rgb, invert_threshold);

    if should_invert {
        rgb = invert_colors_preserving_range(&rgb, pixmap.width() as u32, pixmap.height() as u32);
    }

    let mut jpeg = Cursor::new(Vec::new());
    JpegEncoder::new_with_quality(&mut jpeg, quality)
        .encode(
            &rgb,
            pixmap.width() as u32,
            pixmap.height() as u32,
            ExtendedColorType::Rgb8,
        )
        .with_context(|| format!("Codificar página {}", index + 1))?;

    if let Some(pb) = progress {
        pb.inc(1);
    }

    Ok((format!("page-{:03}.jpg", index + 1), jpeg.into_inner()))
}

fn render_pdf_to_images(
    pdf_path: &Path,
    dpi: u32,
    quality: u8,
    invert: bool,
    invert_pages: &HashSet<usize>,
    invert_threshold: f32,
    grayscale: bool,
    threshold: Option<u8>,
    brightness: f32,
    contrast: f32,
    gamma: f32,
    parallel: bool,
    progress: &MultiProgress,
) -> Result<Vec<(String, Vec<u8>)>> {
    let data = fs::read(pdf_path).with_context(|| format!("Leer {}", pdf_path.display()))?;
    let pdf = match Pdf::new(data) {
        Ok(pdf) => pdf,
        Err(e) => {
            // detectar PDFs protegidos/cifrados y reportarlo.
            let dec_error = e
                .source()
                .and_then(|source| source.downcast_ref::<DecryptionError>().copied());
            if let Some(error) = dec_error {
                return Err(anyhow::anyhow!(
                    "PDF protegido/cifrado ({}): se omite este archivo.",
                    encryption_reason(error)
                ))
                .with_context(|| format!("Abrir {}", pdf_path.display()));
            }
            return Err(e).with_context(|| format!("Abrir {}", pdf_path.display()));
        }
    };
    let pages = pdf.pages();

    if pages.is_empty() {
        return Ok(Vec::new());
    }

    // barra de progreso por PDF (páginas renderizadas).
    let page_bar = progress.add(ProgressBar::new(pages.len() as u64));
    page_bar.set_style(
        ProgressStyle::default_bar()
            .template("[{elapsed_precise}] {bar:40.cyan/blue} {pos}/{len} páginas ({msg})")
            .unwrap()
            .progress_chars("#>-"),
    );
    page_bar.set_message(
        pdf_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string(),
    );

    let interpreter_settings = InterpreterSettings::default();
    let render_settings = RenderSettings::default();
    let scale = dpi as f32 / 72.0;
    let pixmap_settings = PixmapSettings {
        x_scale: scale,
        y_scale: scale,
        bg_color: WHITE,
    };

    if parallel {
        let result = pages
            .par_iter()
            .enumerate()
            .map(|(index, page)| {
                let cache = RenderCache::new();
                render_page(
                    index,
                    page,
                    &cache,
                    &interpreter_settings,
                    &render_settings,
                    &pixmap_settings,
                    quality,
                    invert,
                    invert_pages,
                    invert_threshold,
                    grayscale,
                    threshold,
                    brightness,
                    contrast,
                    gamma,
                    Some(&page_bar),
                )
            })
            .collect::<Vec<_>>()
            .into_iter()
            .collect();
        page_bar.finish_and_clear();
        result
    } else {
        let cache = RenderCache::new();
        let result = pages
            .iter()
            .enumerate()
            .map(|(index, page)| {
                render_page(
                    index,
                    page,
                    &cache,
                    &interpreter_settings,
                    &render_settings,
                    &pixmap_settings,
                    quality,
                    invert,
                    invert_pages,
                    invert_threshold,
                    grayscale,
                    threshold,
                    brightness,
                    contrast,
                    gamma,
                    Some(&page_bar),
                )
            })
            .collect();
        page_bar.finish_and_clear();
        result
    }
}

/// Invierte los colores de una imagen RGB preservando el rango de intensidad de
/// cada canal y manteniendo el color original (no escala de grises).
///
/// Cada canal R, G, B se invierte por separado: se normaliza por el mínimo y
/// máximos reales de ese canal, se aplica `1 - norm` y se devuelve al rango
/// original. Si un canal es uniforme (sin contraste) se deja sin cambios.
fn invert_colors_preserving_range(rgb: &[u8], width: u32, height: u32) -> Vec<u8> {
    let total = (width * height) as usize;

    let mut r_vals: Vec<f32> = Vec::with_capacity(total);
    let mut g_vals: Vec<f32> = Vec::with_capacity(total);
    let mut b_vals: Vec<f32> = Vec::with_capacity(total);

    for pixel in rgb.chunks_exact(3) {
        r_vals.push(pixel[0] as f32);
        g_vals.push(pixel[1] as f32);
        b_vals.push(pixel[2] as f32);
    }

    let channel_range = |vals: &[f32]| -> (f32, f32) {
        vals.iter()
            .copied()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(mn, mx), v| {
                (mn.min(v), mx.max(v))
            })
    };

    let (r_min, r_max) = channel_range(&r_vals);
    let (g_min, g_max) = channel_range(&g_vals);
    let (b_min, b_max) = channel_range(&b_vals);

    let invert_channel = |v: f32, vmin: f32, vmax: f32| -> u8 {
        if vmax == vmin {
            // Canal sin contraste: se deja igual
            return v.clamp(0.0, 255.0) as u8;
        }
        let range = vmax - vmin;
        let norm = (v - vmin) / range;
        let out_norm = 1.0 - norm;
        (out_norm * range + vmin).clamp(0.0, 255.0) as u8
    };

    let mut out = Vec::with_capacity(rgb.len());
    for i in 0..total {
        out.push(invert_channel(r_vals[i], r_min, r_max));
        out.push(invert_channel(g_vals[i], g_min, g_max));
        out.push(invert_channel(b_vals[i], b_min, b_max));
    }

    debug_assert_eq!(out.len(), rgb.len(), "{width}x{height}");
    out
}

/// Convierte una imagen RGB a escala de grises (luminancia ponderada) sin
/// invertir los colores. Cada canal R, G, B se establece al mismo valor gris.
fn to_grayscale(rgb: &mut [u8]) {
    for pixel in rgb.chunks_exact_mut(3) {
        let gray =
            (0.299 * pixel[0] as f32 + 0.587 * pixel[1] as f32 + 0.114 * pixel[2] as f32) as u8;
        pixel[0] = gray;
        pixel[1] = gray;
        pixel[2] = gray;
    }
}

/// Ajuste combinado de brillo, contraste y gamma sobre una imagen RGB usando
/// una tabla de búsqueda (LUT) por canal.
///
/// - `brightness`: desplazamiento aditivo en porcentaje (-100..=100).
/// - `contrast`: factor de contraste alrededor del punto medio 0.5 (1.0 = sin cambio).
/// - `gamma`: corrección gamma (1.0 = sin cambio; <1 aclara, >1 oscurece).
fn adjust_brightness_contrast_gamma(rgb: &mut [u8], brightness: f32, contrast: f32, gamma: f32) {
    let mut lut = [0u8; 256];
    for i in 0..=255u8 {
        let mut v = i as f32 / 255.0;
        v = (v - 0.5) * contrast + 0.5;
        v = v + brightness / 100.0;
        if gamma > 0.0 {
            v = v.powf(1.0 / gamma);
        }
        lut[i as usize] = (v.clamp(0.0, 1.0) * 255.0) as u8;
    }
    for pixel in rgb.chunks_exact_mut(3) {
        pixel[0] = lut[pixel[0] as usize];
        pixel[1] = lut[pixel[1] as usize];
        pixel[2] = lut[pixel[2] as usize];
    }
}

/// Binarización blanco/negro. Cada píxel se vuelve blanco (255) si su
/// luminancia es mayor o igual al umbral, o negro (0) en caso contrario.
fn binarize(rgb: &mut [u8], threshold: u8) {
    for pixel in rgb.chunks_exact_mut(3) {
        let gray =
            (0.299 * pixel[0] as f32 + 0.587 * pixel[1] as f32 + 0.114 * pixel[2] as f32) as u8;
        let v = if gray >= threshold { 255 } else { 0 };
        pixel[0] = v;
        pixel[1] = v;
        pixel[2] = v;
    }
}

/// Devuelve la luminancia promedio normalizada (0.0-1.0) de una imagen RGB.
fn average_luminance(rgb: &[u8]) -> f32 {
    let mut sum: f32 = 0.0;
    let mut count: usize = 0;
    for pixel in rgb.chunks_exact(3) {
        let g = 0.299 * pixel[0] as f32 + 0.587 * pixel[1] as f32 + 0.114 * pixel[2] as f32;
        sum += g;
        count += 1;
    }
    if count == 0 {
        return 0.0;
    }
    (sum / count as f32) / 255.0
}

/// Indica si la página cumple el umbral de brillo para ser invertida.
/// Si `threshold <= 0.0`, siempre devuelve true.
fn meets_threshold(rgb: &[u8], threshold: f32) -> bool {
    if threshold <= 0.0 {
        return true;
    }
    average_luminance(rgb) > threshold
}

/// Descripción de por qué un PDF cifrado no puede leerse.
fn encryption_reason(error: DecryptionError) -> &'static str {
    match error {
        DecryptionError::PasswordProtected => {
            "requiere contraseña (o la contraseña proporcionada es incorrecta)"
        }
        DecryptionError::InvalidEncryption => "cifrado no válido o dañado",
        DecryptionError::UnsupportedAlgorithm => "algoritmo de cifrado no soportado",
    }
}

/// Parsea un archivo de configuración de DPI por archivo PDF.
///
/// Formato: una entrada por línea, `nombre.pdf=300`. Las líneas en blanco y
/// las que comienzan con `#` se ignoran. La clave es el nombre del archivo
/// (con extensión).
fn parse_dpi_config(path: &Path) -> Result<HashMap<String, u32>> {
    let mut map = HashMap::new();
    if !path.exists() {
        return Ok(map);
    }
    let content = fs::read_to_string(path)
        .with_context(|| format!("Leer configuración de DPI {}", path.display()))?;
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, dpi)) = line.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let dpi: u32 = dpi
            .trim()
            .parse()
            .with_context(|| format!("DPI inválido en '{line}'"))?;
        map.insert(name.to_string(), dpi);
    }
    Ok(map)
}

/// Estructura de configuración leída de `cbzforge.toml`.
///
/// Los valores del archivo de configuración pueden ser sobrescritos por los
/// argumentos de línea de comandos.
#[derive(Debug, Deserialize, Default)]
struct Config {
    dpi: Option<u32>,
    quality: Option<u8>,
    workers: Option<usize>,
    #[serde(alias = "keep-pdf")]
    keep_pdf: Option<bool>,
    invert: Option<bool>,
    #[serde(alias = "invert-pages")]
    invert_pages: Option<Vec<usize>>,
    #[serde(alias = "invert-threshold")]
    invert_threshold: Option<f32>,
    grayscale: Option<bool>,
    threshold: Option<u8>,
    brightness: Option<f32>,
    contrast: Option<f32>,
    gamma: Option<f32>,
    max_retries: Option<usize>,
}

/// Lee un archivo de configuración TOML (`cbzforge.toml`).
///
/// Devuelve `None` si el archivo no existe (no es error).
fn load_config(path: &Path) -> Result<Option<Config>> {
    if !path.exists() {
        return Ok(None);
    }
    let content = fs::read_to_string(path)
        .with_context(|| format!("Leer configuración {}", path.display()))?;
    let config: Config =
        toml::from_str(&content).with_context(|| format!("Parsear {}", path.display()))?;
    Ok(Some(config))
}

/// Verifica que un archivo tenga los magic bytes de PDF (`%PDF`).
///
/// Devuelve `Ok(())` si parece un PDF válido, o un `Err` con un mensaje
/// claro si no lo es.
fn validate_pdf_magic(path: &Path) -> Result<()> {
    let data = match fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            return Err(anyhow::anyhow!(
                "No se puede leer {}: {}",
                path.display(),
                e
            ))
        }
    };
    if data.len() < 5 || !data.starts_with(b"%PDF") {
        return Err(anyhow::anyhow!(
            "{} no es un archivo PDF válido (faltan los magic bytes '%PDF')",
            path.display()
        ));
    }
    Ok(())
}

use clap::ArgAction;

#[derive(Parser, Debug)]
#[command(author, version, about = "Convierte archivos PDF a CBZ")]
struct Args {
    /// Archivo PDF o carpeta de entrada (default: directorio actual)
    #[arg(index = 1)]
    input: Option<PathBuf>,

    /// Carpeta de salida para los CBZ (default: directorio actual).
    /// Si se especifica, se crea si no existe.
    #[arg(index = 2)]
    output: Option<PathBuf>,

    #[arg(long = "dpi")]
    dpi: Option<u32>,

    #[arg(long = "quality")]
    quality: Option<u8>,

    #[arg(long = "workers")]
    workers: Option<usize>,

    /// Sobrescribir CBZ de salida si ya existe.
    #[arg(long = "force", action = ArgAction::SetTrue)]
    force: bool,

    /// Conservar el PDF original después de crear el CBZ.
    #[arg(long = "keep-pdf", action = ArgAction::SetTrue)]
    keep_pdf: bool,

    /// Invierte los colores de cada página (efecto negativo) antes de comprimir
    #[arg(long = "invert", action = ArgAction::SetTrue)]
    invert: bool,

    /// Páginas específicas a invertir (1-indexed, separadas por coma, ej: 1,3,5).
    /// Si se omite con --invert, se aplican a todas las páginas.
    #[arg(long = "invert-pages", value_delimiter = ',')]
    invert_pages: Vec<usize>,

    /// Umbral de brillo (0.0-1.0): solo invierte si la luminancia promedio de la
    /// página supera este valor.
    #[arg(long = "invert-threshold")]
    invert_threshold: Option<f32>,

    /// Convierte las páginas a escala de grises sin invertir los colores.
    #[arg(long = "grayscale", action = ArgAction::SetTrue)]
    grayscale: bool,

    /// Umbral de binarización blanco/negro (0-255). Los píxeles con luminancia
    /// >= umbral se vuelven blancos, el resto negros. Desactivado por defecto.
    #[arg(long = "threshold")]
    threshold: Option<u8>,

    /// Ajuste de brillo en porcentaje (-100..=100, 0 = sin cambio).
    #[arg(long = "brightness")]
    brightness: Option<f32>,

    /// Factor de contraste (1.0 = sin cambio; >1 aumenta el contraste).
    #[arg(long = "contrast")]
    contrast: Option<f32>,

    /// Corrección gamma (1.0 = sin cambio; <1 aclara, >1 oscurece).
    #[arg(long = "gamma")]
    gamma: Option<f32>,

    /// Archivo de configuración con sobrescritura de DPI por PDF
    /// (formato: `nombre.pdf=300`, una entrada por línea).
    #[arg(long = "dpi-config")]
    dpi_config: Option<PathBuf>,

    /// Archivo de configuración TOML con opciones frecuentes
    /// (dpi, quality, workers, keep-pdf, invert, etc.).
    #[arg(long = "config", default_value = "cbzforge.toml")]
    config: PathBuf,

    /// Número máximo de reintentos para un PDF que falle por error transitorio.
    #[arg(long = "max-retries")]
    max_retries: Option<usize>,
}

fn find_pdfs(path: &Path) -> Vec<PathBuf> {
    let mut pdfs: Vec<PathBuf> = Vec::new();

    if path.is_file() {
        if path.extension().map_or(false, |ext| ext == "pdf") {
            pdfs.push(path.to_path_buf());
        }
    } else if path.is_dir() {
        for entry in WalkDir::new(path).into_iter().filter_map(|e| e.ok()) {
            let p = entry.path();
            if p.is_file() && p.extension().map_or(false, |ext| ext == "pdf") {
                pdfs.push(p.to_path_buf());
            }
        }
    }

    pdfs.sort();
    pdfs
}

fn pdf_to_cbz(
    pdf_path: &Path,
    output_dir: &Path,
    dpi: u32,
    quality: u8,
    force: bool,
    keep_pdf: bool,
    invert: bool,
    invert_pages: &HashSet<usize>,
    invert_threshold: f32,
    grayscale: bool,
    threshold: Option<u8>,
    brightness: f32,
    contrast: f32,
    gamma: f32,
    dpi_override: Option<u32>,
    workers: usize,
    max_retries: usize,
    progress: &MultiProgress,
) -> Result<bool> {
    let stem = pdf_path
        .file_stem()
        .context("Obtener nombre del archivo")?
        .to_string_lossy();

    let cbz_name = format!("{}.cbz", stem);
    let cbz_path = output_dir.join(&cbz_name);

    if cbz_path.exists() && !force {
        progress
            .suspend(|| eprintln!("⚠️  {} ya existe. Usa --force para sobrescribir.", cbz_name));
        return Ok(false);
    }

    // Sobrescribir DPI por archivo si hay una entrada en la configuración.
    let effective_dpi = dpi_override.unwrap_or(dpi);

    let invert_pages_set: HashSet<usize> = invert_pages.iter().copied().collect();

    // Reintentar hasta max_retries veces en caso de error transitorio.
    let mut last_error: Option<anyhow::Error> = None;
    for attempt in 0..=max_retries {
        let result = (|| -> Result<Vec<(String, Vec<u8>)>> {
            render_pdf_to_images(
                pdf_path,
                effective_dpi,
                quality,
                invert,
                &invert_pages_set,
                invert_threshold,
                grayscale,
                threshold,
                brightness,
                contrast,
                gamma,
                workers > 1,
                progress,
            )
        })();

        match result {
            Ok(images) => {
                if images.is_empty() {
                    progress.suspend(|| {
                        eprintln!("⚠️  El PDF {} no generó imágenes.", pdf_path.display())
                    });
                    return Ok(false);
                }

                // Comprimir a CBZ (zip)
                let zip_file = fs::File::create(&cbz_path)?;
                let mut zip = zip::ZipWriter::new(zip_file);
                let options =
                    FileOptions::default().compression_method(zip::CompressionMethod::Deflated);

                for (name, content) in images {
                    zip.start_file(name, options)?;
                    std::io::copy(&mut Cursor::new(content), &mut zip)?;
                }
                zip.finish()?;

                if !keep_pdf {
                    fs::remove_file(pdf_path)?;
                }

                progress.suspend(|| println!("📦 Comprimido: {}", cbz_name));
                return Ok(true);
            }
            Err(e) => {
                last_error = Some(e);
                if attempt < max_retries {
                    progress.suspend(|| {
                        eprintln!(
                            "⚠️  Intento {}/{} falló para {}, reintentando...",
                            attempt + 1,
                            max_retries + 1,
                            pdf_path.display()
                        )
                    });
                }
            }
        }
    }

    Err(last_error
        .unwrap_or_else(|| anyhow::anyhow!("Error desconocido procesando {}", pdf_path.display())))
}

fn main() {
    let args = Args::parse();

    // --- Cargar configuración desde cbzforge.toml ---
    let config = load_config(&args.config).unwrap_or_else(|e| {
        eprintln!("⚠️  No se pudo leer el archivo de configuración: {e}");
        None
    });

    // Resolución de valores: CLI > config TOML > valor por defecto hardcodeado.
    let dpi = args
        .dpi
        .or(config.as_ref().and_then(|c| c.dpi))
        .unwrap_or(200);
    let quality = args
        .quality
        .or(config.as_ref().and_then(|c| c.quality))
        .unwrap_or(90);
    let workers = args
        .workers
        .or(config.as_ref().and_then(|c| c.workers))
        .unwrap_or(4);
    let keep_pdf = args.keep_pdf || config.as_ref().and_then(|c| c.keep_pdf).unwrap_or(false);
    let invert = args.invert || config.as_ref().and_then(|c| c.invert).unwrap_or(false);
    let invert_pages = if !args.invert_pages.is_empty() {
        args.invert_pages.clone()
    } else {
        config
            .as_ref()
            .and_then(|c| c.invert_pages.clone())
            .unwrap_or_default()
    };
    let invert_threshold = args
        .invert_threshold
        .or(config.as_ref().and_then(|c| c.invert_threshold))
        .unwrap_or(0.0);
    let grayscale = args.grayscale || config.as_ref().and_then(|c| c.grayscale).unwrap_or(false);
    let threshold = args.threshold.or(config.as_ref().and_then(|c| c.threshold));
    let brightness = args
        .brightness
        .or(config.as_ref().and_then(|c| c.brightness))
        .unwrap_or(0.0);
    let contrast = args
        .contrast
        .or(config.as_ref().and_then(|c| c.contrast))
        .unwrap_or(1.0);
    let gamma = args
        .gamma
        .or(config.as_ref().and_then(|c| c.gamma))
        .unwrap_or(1.0);

    let max_retries = args
        .max_retries
        .or(config.as_ref().and_then(|c| c.max_retries))
        .unwrap_or(3);

    let input_path = args
        .input
        .unwrap_or_else(|| std::env::current_dir().unwrap());
    let output_dir = args
        .output
        .unwrap_or_else(|| std::env::current_dir().unwrap());

    if let Err(e) = fs::create_dir_all(&output_dir) {
        eprintln!("❌ No se pudo crear el directorio de salida: {}", e);
        std::process::exit(1);
    }

    let pdfs = find_pdfs(&input_path);
    let total = pdfs.len();

    if pdfs.is_empty() {
        println!("No se encontraron archivos PDF para procesar.");
        return;
    }

    println!(
        "Procesando {} PDFs (dpi={}, quality={}, workers={})",
        total, dpi, quality, workers
    );

    // barra de progreso global (PDFs completados).
    let progress = MultiProgress::new();
    let global_bar = progress.add(ProgressBar::new(total as u64));
    global_bar.set_style(
        ProgressStyle::default_bar()
            .template("[{elapsed_precise}] {bar:40.green/white} {pos}/{len} PDFs ({msg})")
            .unwrap()
            .progress_chars("#>-"),
    );

    let invert_pages_set: HashSet<usize> = invert_pages.iter().copied().collect();

    // Leer configuración de DPI por archivo si se proporciona.
    let dpi_config = args
        .dpi_config
        .as_ref()
        .map(|p| parse_dpi_config(p.as_path()))
        .transpose()
        .unwrap_or_else(|e| {
            eprintln!("⚠️  No se pudo leer el archivo de configuración de DPI: {e}");
            None
        });

    // Conservar las rutas para el procesamiento secuencial de resultados.
    let pdf_paths: Vec<PathBuf> = pdfs.clone();

    rayon::ThreadPoolBuilder::new()
        .num_threads(workers)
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
                        dpi,
                        quality,
                        args.force,
                        keep_pdf,
                        invert,
                        &invert_pages_set,
                        invert_threshold,
                        grayscale,
                        threshold,
                        brightness,
                        contrast,
                        gamma,
                        dpi_override,
                        workers,
                        max_retries,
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
            println!("✅ {} convertidos de {}", ok_count, total);

            // --- Escribir reporte de errores (errores.log) ---
            if !errors.is_empty() {
                let log_path = output_dir.join("errores.log");
                let mut log_content = String::new();
                log_content.push_str("Reporte de errores de conversión CBZForge\n");
                log_content.push_str("==========================================\n\n");
                for (pdf_path, err_msg) in &errors {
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
        });
}
