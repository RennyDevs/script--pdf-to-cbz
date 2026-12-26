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
use std::sync::atomic::{AtomicU64, Ordering};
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
/// - `gamma`: corrección gamma (1.0 = sin cambio; >1 aclara medios tonos,
///   <1 los oscurece; se aplica como `v^(1/gamma)`).
fn adjust_brightness_contrast_gamma(rgb: &mut [u8], brightness: f32, contrast: f32, gamma: f32) {
    // Parámetros neutros: contrato exacto de identidad. Sin esta guarda, la
    // aritmética f32 de la LUT ((v - 0.5) * contraste + 0.5) puede introducir
    // deriva de ±1 en algunos niveles según la plataforma.
    if brightness == 0.0 && contrast == 1.0 && gamma == 1.0 {
        return;
    }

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
/// (con extensión). Un DPI de 0 se considera inválido.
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
        if dpi == 0 {
            anyhow::bail!("DPI debe ser mayor que 0 en '{line}'");
        }
        map.insert(name.to_string(), dpi);
    }
    Ok(map)
}

/// Estructura de configuración leída de `cbzforge.toml`.
///
/// Los valores del archivo de configuración pueden ser sobrescritos por los
/// argumentos de línea de comandos.
#[derive(Debug, Deserialize, Default, PartialEq)]
struct Config {
    dpi: Option<u32>,
    quality: Option<u8>,
    workers: Option<usize>,
    #[serde(alias = "keep-pdf")]
    keep_pdf: Option<bool>,
    #[serde(alias = "delete-pdf")]
    delete_pdf: Option<bool>,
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
/// Es solo una validación temprana de entrada: NO constituye una validación
/// completa del formato PDF (la estructura se comprueba al abrir el archivo
/// con Hayro).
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

    /// (Obsoleto, se ignora) Los PDFs se conservan por defecto; usa
    /// --delete-pdf para eliminar el original de forma explícita.
    #[arg(long = "keep-pdf", action = ArgAction::SetTrue)]
    keep_pdf: bool,

    /// Eliminar el PDF original después de crear el CBZ. Por defecto los
    /// PDFs se conservan; esta opción es el permiso explícito para borrarlos.
    #[arg(long = "delete-pdf", action = ArgAction::SetTrue)]
    delete_pdf: bool,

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

    /// Corrección gamma (1.0 = sin cambio; >1 aclara medios tonos, <1 los oscurece).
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

impl Default for Args {
    /// Valores "sin especificar" para construir argumentos en tests.
    /// `config` refleja el default real de Clap (`cbzforge.toml`).
    fn default() -> Self {
        Args {
            input: None,
            output: None,
            dpi: None,
            quality: None,
            workers: None,
            force: false,
            keep_pdf: false,
            delete_pdf: false,
            invert: false,
            invert_pages: Vec::new(),
            invert_threshold: None,
            grayscale: false,
            threshold: None,
            brightness: None,
            contrast: None,
            gamma: None,
            dpi_config: None,
            config: PathBuf::from("cbzforge.toml"),
            max_retries: None,
        }
    }
}

/// Configuración efectiva con los valores ya resueltos (CLI > TOML > defaults).
///
/// Se separa de `Args` y de `Config` para que la precedencia pueda probarse
/// sin ejecutar el binario. La validación de rangos ocurre después, sobre los
/// valores de esta estructura, en `validate_settings`.
#[derive(Debug, PartialEq)]
struct EffectiveSettings {
    dpi: u32,
    quality: u8,
    workers: usize,
    keep_pdf: bool,
    delete_pdf: bool,
    invert: bool,
    invert_pages: Vec<usize>,
    invert_threshold: f32,
    grayscale: bool,
    threshold: Option<u8>,
    brightness: f32,
    contrast: f32,
    gamma: f32,
    max_retries: usize,
}

/// Resuelve la configuración efectiva aplicando la precedencia
/// CLI > TOML > defaults.
///
/// Nota sobre booleanos: los flags de Clap con acción SetTrue solo pueden
/// activarse desde la CLI; un flag ausente no desactiva un valor del TOML.
/// La corrección completa (presencia explícita en ambas direcciones);
// los tests documentan la semántica actual.
fn resolve_settings(args: &Args, config: Option<&Config>) -> EffectiveSettings {
    let dpi = args
        .dpi
        .or_else(|| config.and_then(|c| c.dpi))
        .unwrap_or(200);
    let quality = args
        .quality
        .or_else(|| config.and_then(|c| c.quality))
        .unwrap_or(90);
    let workers = args
        .workers
        .or_else(|| config.and_then(|c| c.workers))
        .unwrap_or(4);
    let keep_pdf =
        args.keep_pdf || config.map(|c| c.keep_pdf.unwrap_or(false)).unwrap_or(false);
    let delete_pdf = args.delete_pdf
        || config
            .map(|c| c.delete_pdf.unwrap_or(false))
            .unwrap_or(false);
    let invert = args.invert || config.map(|c| c.invert.unwrap_or(false)).unwrap_or(false);
    let invert_pages = if !args.invert_pages.is_empty() {
        args.invert_pages.clone()
    } else {
        config
            .and_then(|c| c.invert_pages.clone())
            .unwrap_or_default()
    };
    let invert_threshold = args
        .invert_threshold
        .or_else(|| config.and_then(|c| c.invert_threshold))
        .unwrap_or(0.0);
    let grayscale =
        args.grayscale || config.map(|c| c.grayscale.unwrap_or(false)).unwrap_or(false);
    let threshold = args.threshold.or_else(|| config.and_then(|c| c.threshold));
    let brightness = args
        .brightness
        .or_else(|| config.and_then(|c| c.brightness))
        .unwrap_or(0.0);
    let contrast = args
        .contrast
        .or_else(|| config.and_then(|c| c.contrast))
        .unwrap_or(1.0);
    let gamma = args
        .gamma
        .or_else(|| config.and_then(|c| c.gamma))
        .unwrap_or(1.0);
    let max_retries = args
        .max_retries
        .or_else(|| config.and_then(|c| c.max_retries))
        .unwrap_or(3);

    EffectiveSettings {
        dpi,
        quality,
        workers,
        keep_pdf,
        delete_pdf,
        invert,
        invert_pages,
        invert_threshold,
        grayscale,
        threshold,
        brightness,
        contrast,
        gamma,
        max_retries,
    }
}

/// Enumera los PDFs de forma determinista (orden estable por ruta).
///
/// Acepta la extensión `.pdf` sin distinguir mayúsculas/minúsculas. Los
/// errores de recorrido (permisos, rutas inaccesibles) NO se descartan en
/// silencio: se devuelven como una lista de diagnósticos junto con los PDFs
/// encontrados.
fn find_pdfs(path: &Path) -> Result<(Vec<PathBuf>, Vec<String>)> {
    let mut pdfs: Vec<PathBuf> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    let metadata = fs::metadata(path)
        .map_err(|e| anyhow::anyhow!("Entrada no accesible {}: {}", path.display(), e))?;

    if metadata.is_file() {
        if path
            .extension()
            .map_or(false, |ext| ext.eq_ignore_ascii_case("pdf"))
        {
            pdfs.push(path.to_path_buf());
        } else {
            return Err(anyhow::anyhow!(
                "El archivo de entrada {} no tiene extensión .pdf",
                path.display()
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
        return Err(anyhow::anyhow!(
            "La entrada {} no es un archivo ni un directorio",
            path.display()
        ));
    }

    pdfs.sort();
    Ok((pdfs, errors))
}

/// Detecta colisiones de nombres de salida ANTES de procesar: dos PDFs que
/// generarían el mismo archivo CBZ, incluyendo colisiones que solo se
/// aprecian ignorando mayúsculas/minúsculas (sistemas de archivos que no
/// distinguen el caso). Aborta el lote con un diagnóstico que enumera las
/// entradas en conflicto.
fn detect_output_collisions(pdfs: &[PathBuf]) -> Result<()> {
    let mut groups: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for pdf in pdfs {
        let stem = pdf
            .file_stem()
            .context("Obtener nombre del archivo")?
            .to_string_lossy()
            .to_lowercase();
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
    Err(anyhow::anyhow!(msg))
}

/// Valida los valores efectivos de configuración (CLI > TOML > defaults)
/// antes de crear directorios o procesar archivos. Un valor inválido produce
/// un error claro y debe terminar el programa con código de salida no cero;
/// nunca se sustituye silenciosamente por un valor por defecto.
fn validate_settings(
    dpi: u32,
    quality: u8,
    workers: usize,
    brightness: f32,
    contrast: f32,
    gamma: f32,
    invert_threshold: f32,
    invert_pages: &[usize],
) -> Result<()> {
    if dpi == 0 {
        return Err(anyhow::anyhow!("--dpi debe ser mayor que 0"));
    }
    if quality == 0 || quality > 100 {
        return Err(anyhow::anyhow!(
            "--quality debe estar entre 1 y 100 (valor efectivo: {quality})"
        ));
    }
    if workers == 0 {
        return Err(anyhow::anyhow!("--workers debe ser mayor que 0"));
    }
    if !brightness.is_finite() || !(-100.0..=100.0).contains(&brightness) {
        return Err(anyhow::anyhow!(
            "--brightness debe estar entre -100 y 100 (valor efectivo: {brightness})"
        ));
    }
    if !contrast.is_finite() || contrast <= 0.0 {
        return Err(anyhow::anyhow!(
            "--contrast debe ser positivo (valor efectivo: {contrast})"
        ));
    }
    if !gamma.is_finite() || gamma <= 0.0 {
        return Err(anyhow::anyhow!("--gamma debe ser positivo (valor efectivo: {gamma})"));
    }
    if !invert_threshold.is_finite() || !(0.0..=1.0).contains(&invert_threshold) {
        return Err(anyhow::anyhow!(
            "--invert-threshold debe estar entre 0.0 y 1.0 (valor efectivo: {invert_threshold})"
        ));
    }
    if let Some(page) = invert_pages.iter().find(|p| **p == 0) {
        return Err(anyhow::anyhow!(
            "--invert-pages usa numeración 1-indexed; el valor {page} no es válido"
        ));
    }
    // `threshold` es u8, por lo que su rango (0-255) ya está garantizado por
    // el tipo; no hay rango adicional que validar.
    Ok(())
}

/// Contador para nombres temporales únicos por trabajo, de modo que varias
/// conversiones concurrentes no colisionen entre sí.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Genera la ruta de un archivo temporal único en el mismo directorio del
/// CBZ final.
fn temp_cbz_path(output_dir: &Path, stem: &str) -> PathBuf {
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
fn write_cbz_atomic(
    temp_path: &Path,
    final_path: &Path,
    images: &[(String, Vec<u8>)],
) -> Result<()> {
    let write = (|| -> Result<()> {
        let file = fs::File::create(temp_path)
            .with_context(|| format!("Crear temporal {}", temp_path.display()))?;
        let mut zip = zip::ZipWriter::new(file);
        let options =
            FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, content) in images {
            zip.start_file(name.clone(), options)?;
            std::io::copy(&mut Cursor::new(content), &mut zip)?;
        }
        // `finish` cierra el archivo y verifica que la escritura terminó bien.
        zip.finish()?;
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
            fs::remove_file(final_path)
                .with_context(|| format!("Retirar {}", final_path.display()))?
        }
        fs::rename(temp_path, final_path)
            .with_context(|| format!("Publicar {}", final_path.display()))?;
        Ok(())
    })();

    if publish.is_err() {
        let _ = fs::remove_file(temp_path);
    }
    publish
}

fn pdf_to_cbz(
    pdf_path: &Path,
    output_dir: &Path,
    dpi: u32,
    quality: u8,
    force: bool,
    delete_pdf: bool,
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

                // Escritura atómica del CBZ: temporal único + rename.
                let temp_path = temp_cbz_path(output_dir, &stem);
                write_cbz_atomic(&temp_path, &cbz_path, &images)?;

                // El PDF original se elimina únicamente después de publicar el
                // CBZ final y solo si la política de borrado lo autoriza.
                if delete_pdf {
                    fs::remove_file(pdf_path)
                        .with_context(|| format!("Eliminar {}", pdf_path.display()))?;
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

    // Resolución de valores efectivos: CLI > config TOML > valor por defecto.
    let settings = resolve_settings(&args, config.as_ref());

    // Política destructiva: los PDFs se conservan por defecto; la eliminación
    // requiere permiso explícito (--delete-pdf). keep-pdf es obsoleto (no-op),
    // pero combinarlo con delete-pdf es una contradicción que debe fallar.
    if settings.keep_pdf && settings.delete_pdf {
        eprintln!("❌ Configuración contradictoria: keep-pdf y delete-pdf no pueden combinarse.");
        std::process::exit(1);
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
        std::process::exit(1);
    }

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

    // errores de recorrido y lectura explícitos, extensión .pdf sin
    // distinguir mayúsculas/minúsculas y orden determinista.
    let (pdfs, walk_errors) = match find_pdfs(&input_path) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("❌ {e}");
            std::process::exit(1);
        }
    };

    for err in &walk_errors {
        eprintln!("⚠️  {err}");
    }

    let total = pdfs.len();

    if pdfs.is_empty() {
        println!("No se encontraron archivos PDF para procesar.");
        return;
    }

    // detectar colisiones de nombres de salida antes de procesar nada.
    if let Err(e) = detect_output_collisions(&pdfs) {
        eprintln!("❌ {e}");
        std::process::exit(1);
    }

    println!(
        "Procesando {} PDFs (dpi={}, quality={}, workers={})",
        total, settings.dpi, settings.quality, settings.workers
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

    let invert_pages_set: HashSet<usize> = settings.invert_pages.iter().copied().collect();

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

    // `had_errors` es verdadero si al menos una conversión falló o hubo
    // errores de recorrido; en ese caso el proceso termina con código no cero.
    let had_errors = rayon::ThreadPoolBuilder::new()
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
            println!("✅ {} convertidos de {}", ok_count, total);
            if !walk_errors.is_empty() {
                println!(
                    "⚠️  {} errores de recorrido de directorios (ver avisos en stderr)",
                    walk_errors.len()
                );
            }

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

            // Código de salida no cero si el lote tuvo errores de conversión
            // o de recorrido.
            !errors.is_empty() || !walk_errors.is_empty()
        });

    if had_errors {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        // En sistemas de archivos que no distinguen mayúsculas, libro.pdf y
        // LIBRO.pdf producirían el mismo CBZ.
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
