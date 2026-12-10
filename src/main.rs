use anyhow::{Context, Result};
use clap::Parser;
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::page::Page;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{render, PixmapSettings, RenderCache, RenderSettings};
use image::codecs::jpeg::JpegEncoder;
use image::ExtendedColorType;
use rayon::iter::{
    IndexedParallelIterator, IntoParallelIterator, IntoParallelRefIterator, ParallelIterator,
};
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

    if invert {
        rgb = invert_colors_preserving_range(
            &rgb,
            pixmap.width() as u32,
            pixmap.height() as u32,
        );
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

    Ok((format!("page-{:03}.jpg", index + 1), jpeg.into_inner()))
}

fn render_pdf_to_images(
    pdf_path: &Path,
    dpi: u32,
    quality: u8,
    invert: bool,
    parallel: bool,
) -> Result<Vec<(String, Vec<u8>)>> {
    let data = fs::read(pdf_path).with_context(|| format!("Leer {}", pdf_path.display()))?;
    let pdf = Pdf::new(data).context("Abrir PDF")?;
    let pages = pdf.pages();

    if pages.is_empty() {
        return Ok(Vec::new());
    }

    let interpreter_settings = InterpreterSettings::default();
    let render_settings = RenderSettings::default();
    let scale = dpi as f32 / 72.0;
    let pixmap_settings = PixmapSettings {
        x_scale: scale,
        y_scale: scale,
        bg_color: WHITE,
    };

    if parallel {
        pages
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
                )
            })
            .collect::<Vec<_>>()
            .into_iter()
            .collect()
    } else {
        let cache = RenderCache::new();
        pages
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
                )
            })
            .collect()
    }
}

/// Invierte los colores de una imagen RGB preservando el rango real de intensidad
///
/// Convierte cada píxel a luminancia, normaliza por el mínimo y máximo reales de la
/// imagen, aplica `1 - norm` y devuelve el resultado al rango original. Si la imagen
/// es uniforme (sin contraste) se devuelve sin cambios.
fn invert_colors_preserving_range(rgb: &[u8], width: u32, height: u32) -> Vec<u8> {
    let total = (width * height) as usize;
    let mut gray: Vec<f32> = Vec::with_capacity(total);

    for pixel in rgb.chunks_exact(3) {
        let g = 0.299 * pixel[0] as f32 + 0.587 * pixel[1] as f32 + 0.114 * pixel[2] as f32;
        gray.push(g);
    }

    let imin = gray.iter().copied().fold(f32::INFINITY, f32::min);
    let imax = gray.iter().copied().fold(f32::NEG_INFINITY, f32::max);

    let mut out = Vec::with_capacity(rgb.len());

    if imax == imin {
        // Imagen sin contraste: el negativo sería igual
        for &g in &gray {
            let v = g.clamp(0.0, 255.0) as u8;
            out.extend_from_slice(&[v, v, v]);
        }
    } else {
        let range = imax - imin;
        for &g in &gray {
            let norm = (g - imin) / range;
            let out_norm = 1.0 - norm;
            let v = (out_norm * range + imin).clamp(0.0, 255.0) as u8;
            out.extend_from_slice(&[v, v, v]);
        }
    }

    debug_assert_eq!(out.len(), rgb.len(), "{width}x{height}");
    out
}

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

    #[arg(long = "dpi", default_value = "200")]
    dpi: u32,

    #[arg(long = "quality", default_value = "90")]
    quality: u8,

    #[arg(long = "workers", default_value = "4")]
    workers: usize,

    #[arg(long = "force")]
    force: bool,

    #[arg(long = "keep-pdf")]
    keep_pdf: bool,

    /// Invierte los colores de cada página (efecto negativo) antes de comprimir
    #[arg(long = "invert")]
    invert: bool,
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
    workers: usize,
) -> Result<bool> {
    let stem = pdf_path
        .file_stem()
        .context("Obtener nombre del archivo")?
        .to_string_lossy();

    let cbz_name = format!("{}.cbz", stem);
    let cbz_path = output_dir.join(&cbz_name);

    if cbz_path.exists() && !force {
        eprintln!("⚠️  {} ya existe. Usa --force para sobrescribir.", cbz_name);
        return Ok(false);
    }

    let images = render_pdf_to_images(pdf_path, dpi, quality, invert, workers > 1)
        .with_context(|| format!("Renderizar {}", pdf_path.display()))?;

    if images.is_empty() {
        eprintln!("⚠️  El PDF {} no generó imágenes.", pdf_path.display());
        return Ok(false);
    }

    // Comprimir a CBZ (zip)
    let zip_file = fs::File::create(&cbz_path)?;
    let mut zip = zip::ZipWriter::new(zip_file);
    let options = FileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    for (name, content) in images {
        zip.start_file(name, options)?;
        std::io::copy(&mut Cursor::new(content), &mut zip)?;
    }
    zip.finish()?;

    if !keep_pdf {
        fs::remove_file(pdf_path)?;
    }

    println!("📦 Comprimido: {}", cbz_name);
    Ok(true)
}

fn main() {
    let args = Args::parse();

    let input_path = args
        .input
        .unwrap_or_else(|| std::env::current_dir().unwrap());
    let output_dir = args
        .output
        .unwrap_or_else(|| std::env::current_dir().unwrap());

    // Crear directorio de salida si no existe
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
        total, args.dpi, args.quality, args.workers
    );

    rayon::ThreadPoolBuilder::new()
        .num_threads(args.workers)
        .build()
        .unwrap()
        .install(|| {
            let ok_count = pdfs
                .into_par_iter()
                .filter(|pdf| {
                    match pdf_to_cbz(
                        pdf,
                        &output_dir,
                        args.dpi,
                        args.quality,
                        args.force,
                        args.keep_pdf,
                        args.invert,
                        args.workers,
                    ) {
                        Ok(success) => success,
                        Err(error) => {
                            eprintln!("❌ Error procesando {}: {:#}", pdf.display(), error);
                            false
                        }
                    }
                })
                .count();

            println!("✅ {} convertidos de {}", ok_count, total);
        });
}
