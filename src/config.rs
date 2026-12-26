//! Fuentes de configuración (TOML y DPI por archivo) y settings efectivos.
//!
//! Coexisten tres tipos con roles distintos:
//!
//! - [`crate::cli::Args`]: argumentos de CLI (cualquier campo puede estar
//!   ausente);
//! - [`Config`]: configuración parcial deserializada de `cbzforge.toml`
//!   (todos los campos son `Option`);
//! - [`EffectiveSettings`]: configuración final con valores ya resueltos por
//!   precedencia CLI > TOML > defaults, agrupada en [`ConversionSettings`]
//!   (cómo convertir) y [`RuntimeSettings`] (cómo ejecutar).

use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use crate::error::{AppError, ErrorKind, Result};

/// Estructura de configuración leída de `cbzforge.toml`.
///
/// Los valores del archivo de configuración pueden ser sobrescritos por los
/// argumentos de línea de comandos. Las claves desconocidas se rechazan: un
/// typo en el archivo produce un error de parseo explícito en lugar de
/// ignorarse en silencio.
#[derive(Debug, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub dpi: Option<u32>,
    pub quality: Option<u8>,
    pub workers: Option<usize>,
    #[serde(alias = "keep-pdf")]
    pub keep_pdf: Option<bool>,
    #[serde(alias = "delete-pdf")]
    pub delete_pdf: Option<bool>,
    pub invert: Option<bool>,
    #[serde(alias = "invert-pages")]
    pub invert_pages: Option<Vec<usize>>,
    #[serde(alias = "invert-threshold")]
    pub invert_threshold: Option<f32>,
    pub grayscale: Option<bool>,
    pub threshold: Option<u8>,
    pub brightness: Option<f32>,
    pub contrast: Option<f32>,
    pub gamma: Option<f32>,
    pub max_retries: Option<usize>,
}

/// Lee un archivo de configuración TOML (`cbzforge.toml`).
///
/// Devuelve `None` si el archivo no existe (no es error).
pub fn load_config(path: &Path) -> Result<Option<Config>> {
    if !path.exists() {
        return Ok(None);
    }
    let content = fs::read_to_string(path).map_err(|e| {
        AppError::with_source(
            ErrorKind::Io,
            e,
            format!("Leer configuración {}", path.display()),
        )
    })?;
    let config: Config = toml::from_str(&content).map_err(|e| {
        AppError::with_source(ErrorKind::Config, e, format!("Parsear {}", path.display()))
    })?;
    Ok(Some(config))
}

/// Parsea un archivo de configuración de DPI por archivo PDF.
///
/// Formato: una entrada por línea, `nombre.pdf=300`. Las líneas en blanco y
/// las que comienzan con `#` se ignoran. La clave es el nombre del archivo
/// (con extensión). Un DPI de 0 se considera inválido.
pub fn parse_dpi_config(path: &Path) -> Result<HashMap<String, u32>> {
    let mut map = HashMap::new();
    if !path.exists() {
        return Ok(map);
    }
    let content = fs::read_to_string(path)
        .map_err(|e| AppError::with_source(ErrorKind::Io, e, format!("Leer configuración de DPI {}", path.display())))?;
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, dpi)) = line.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let dpi: u32 = dpi.trim().parse().map_err(|_| {
            AppError::new(ErrorKind::Config, format!("DPI inválido en '{line}'"))
        })?;
        if dpi == 0 {
            return Err(AppError::new(
                ErrorKind::Config,
                format!("DPI debe ser mayor que 0 en '{line}'"),
            ));
        }
        map.insert(name.to_string(), dpi);
    }
    Ok(map)
}

/// Filtros de calidad de imagen aplicados a cada página renderizada.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageFilters {
    /// Convertir a escala de grises antes que los demás filtros.
    pub grayscale: bool,
    /// Umbral de binarización (0-255); `None` desactiva la binarización.
    pub threshold: Option<u8>,
    /// Ajuste de brillo en porcentaje (-100..=100; 0 = sin cambio).
    pub brightness: f32,
    /// Factor de contraste (1.0 = sin cambio).
    pub contrast: f32,
    /// Corrección gamma (1.0 = sin cambio).
    pub gamma: f32,
}

/// Ajustes de inversión de colores, aplicados después de los filtros de
/// calidad.
#[derive(Debug, Clone, PartialEq)]
pub struct InversionSettings {
    /// Si la inversión está activa.
    pub enabled: bool,
    /// Páginas a invertir (1-indexed); vacío = todas las páginas.
    pub pages: HashSet<usize>,
    /// Umbral de luminancia (0.0-1.0): solo invierte si la luminancia
    /// promedio de la página supera este valor.
    pub luminance_threshold: f32,
}

/// Cómo convertir cada PDF: resolución, calidad JPEG y filtros de imagen.
#[derive(Debug, Clone, PartialEq)]
pub struct ConversionSettings {
    pub dpi: u32,
    pub quality: u8,
    pub filters: ImageFilters,
    pub inversion: InversionSettings,
}

/// Cómo ejecutar el lote: paralelismo, reintentos y política de archivos.
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeSettings {
    pub workers: usize,
    pub max_retries: usize,
    /// Sobrescribir el CBZ de salida si ya existe.
    pub force: bool,
    /// Eliminar el PDF original después de publicar el CBZ final.
    pub delete_pdf: bool,
    /// (Obsoleto, no-op) Los PDFs se conservan por defecto; se conserva el
    /// valor solo para detectar contradicciones con `delete_pdf`.
    pub keep_pdf: bool,
}

/// Configuración efectiva con los valores ya resueltos (CLI > TOML >
/// defaults).
///
/// Se separa de `Args` y de `Config` para que la precedencia pueda probarse
/// sin ejecutar el binario. Los parámetros que tienen default son valores
/// planos (sin `Option`); la única excepción es el umbral de binarización,
/// cuyo estado "desactivado" no puede representarse con ningún valor de 0-255
/// (`None` significa "apagado"). La validación de rangos ocurre después,
/// sobre los valores de esta estructura, en `validate_settings`.
#[derive(Debug, PartialEq, Clone)]
pub struct EffectiveSettings {
    pub conversion: ConversionSettings,
    pub runtime: RuntimeSettings,
}

/// Resuelve un booleano configurable desde TOML con presencia explícita en
/// ambos sentidos de la CLI.
///
/// Precedencia: `--foo` explícito > `--no-foo` explícito > TOML > default.
/// Indicar `--foo` y `--no-foo` a la vez es una contradicción y produce un
/// error en lugar de elegir arbitrariamente.
fn resolve_flag(
    flag: &str,
    explicit_on: bool,
    explicit_off: bool,
    from_toml: Option<bool>,
    default: bool,
) -> Result<bool> {
    if explicit_on && explicit_off {
        return Err(AppError::new(
            ErrorKind::Config,
            format!(
                "Configuración contradictoria: --{flag} y --no-{flag} no pueden combinarse."
            ),
        ));
    }
    if explicit_on {
        return Ok(true);
    }
    if explicit_off {
        return Ok(false);
    }
    Ok(from_toml.unwrap_or(default))
}

/// Resuelve la configuración efectiva aplicando la precedencia
/// CLI > TOML > defaults.
///
/// Todos los parámetros quedan con valor resuelto. Las opciones booleanas
/// aceptan negación explícita en la CLI (`--no-foo`), de modo que un valor
/// verdadero del TOML puede desactivarse sin editar el archivo. Las
/// combinaciones contradictorias (p. ej. keep-pdf con delete-pdf, o
/// `--invert` con `--no-invert`) producen un error.
pub fn resolve_settings(
    args: &crate::cli::Args,
    config: Option<&Config>,
) -> Result<EffectiveSettings> {
    let dpi = args.dpi.or_else(|| config.and_then(|c| c.dpi)).unwrap_or(200);
    let quality = args
        .quality
        .or_else(|| config.and_then(|c| c.quality))
        .unwrap_or(90);
    let workers = args
        .workers
        .or_else(|| config.and_then(|c| c.workers))
        .unwrap_or(4);

    let keep_pdf = resolve_flag(
        "keep-pdf",
        args.keep_pdf,
        args.no_keep_pdf,
        config.and_then(|c| c.keep_pdf),
        false,
    )?;
    let delete_pdf = resolve_flag(
        "delete-pdf",
        args.delete_pdf,
        args.no_delete_pdf,
        config.and_then(|c| c.delete_pdf),
        false,
    )?;
    if keep_pdf && delete_pdf {
        return Err(AppError::new(
            ErrorKind::Config,
            "Configuración contradictoria: keep-pdf y delete-pdf no pueden combinarse.",
        ));
    }
    let invert = resolve_flag(
        "invert",
        args.invert,
        args.no_invert,
        config.and_then(|c| c.invert),
        false,
    )?;
    let grayscale = resolve_flag(
        "grayscale",
        args.grayscale,
        args.no_grayscale,
        config.and_then(|c| c.grayscale),
        false,
    )?;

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
    let threshold = args.threshold.or_else(|| config.and_then(|c| c.threshold));
    let brightness = args
        .brightness
        .or_else(|| config.and_then(|c| c.brightness))
        .unwrap_or(0.0);
    let contrast = args
        .contrast
        .or_else(|| config.and_then(|c| c.contrast))
        .unwrap_or(1.0);
    let gamma = args.gamma.or_else(|| config.and_then(|c| c.gamma)).unwrap_or(1.0);
    let max_retries = args
        .max_retries
        .or_else(|| config.and_then(|c| c.max_retries))
        .unwrap_or(3);

    Ok(EffectiveSettings {
        conversion: ConversionSettings {
            dpi,
            quality,
            filters: ImageFilters {
                grayscale,
                threshold,
                brightness,
                contrast,
                gamma,
            },
            inversion: InversionSettings {
                enabled: invert,
                pages: invert_pages.into_iter().collect(),
                luminance_threshold: invert_threshold,
            },
        },
        runtime: RuntimeSettings {
            workers,
            max_retries,
            force: args.force,
            delete_pdf,
            keep_pdf,
        },
    })
}

/// Valida los valores efectivos de configuración (CLI > TOML > defaults)
/// antes de crear directorios o procesar archivos. Un valor inválido produce
/// un error claro y debe terminar el programa con código de salida no cero;
/// nunca se sustituye silenciosamente por un valor por defecto.
pub fn validate_settings(settings: &EffectiveSettings) -> Result<()> {
    let conversion = &settings.conversion;
    if conversion.dpi == 0 {
        return Err(AppError::new(ErrorKind::Config, "--dpi debe ser mayor que 0"));
    }
    if conversion.quality == 0 || conversion.quality > 100 {
        return Err(AppError::new(
            ErrorKind::Config,
            format!(
                "--quality debe estar entre 1 y 100 (valor efectivo: {})",
                conversion.quality
            ),
        ));
    }
    if settings.runtime.workers == 0 {
        return Err(AppError::new(
            ErrorKind::Config,
            "--workers debe ser mayor que 0",
        ));
    }
    let filters = &conversion.filters;
    if !filters.brightness.is_finite() || !(-100.0..=100.0).contains(&filters.brightness) {
        return Err(AppError::new(
            ErrorKind::Config,
            format!(
                "--brightness debe estar entre -100 y 100 (valor efectivo: {})",
                filters.brightness
            ),
        ));
    }
    if !filters.contrast.is_finite() || filters.contrast <= 0.0 {
        return Err(AppError::new(
            ErrorKind::Config,
            format!(
                "--contrast debe ser positivo (valor efectivo: {})",
                filters.contrast
            ),
        ));
    }
    if !filters.gamma.is_finite() || filters.gamma <= 0.0 {
        return Err(AppError::new(
            ErrorKind::Config,
            format!("--gamma debe ser positivo (valor efectivo: {})", filters.gamma),
        ));
    }
    let inversion = &conversion.inversion;
    if !inversion.luminance_threshold.is_finite()
        || !(0.0..=1.0).contains(&inversion.luminance_threshold)
    {
        return Err(AppError::new(
            ErrorKind::Config,
            format!(
                "--invert-threshold debe estar entre 0.0 y 1.0 (valor efectivo: {})",
                inversion.luminance_threshold
            ),
        ));
    }
    if let Some(page) = inversion.pages.iter().find(|p| **p == 0) {
        return Err(AppError::new(
            ErrorKind::Config,
            format!(
                "--invert-pages usa numeración 1-indexed; el valor {page} no es válido"
            ),
        ));
    }
    // `threshold` es u8, por lo que su rango (0-255) ya está garantizado por
    // el tipo; no hay rango adicional que validar.
    Ok(())
}