//! Carga, fusión y validación de TOML y DPI por archivo.

use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// Estructura de configuración leída de `cbzforge.toml`.
///
/// Los valores del archivo de configuración pueden ser sobrescritos por los
/// argumentos de línea de comandos.
#[derive(Debug, Deserialize, Default, PartialEq)]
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
    let content = fs::read_to_string(path)
        .with_context(|| format!("Leer configuración {}", path.display()))?;
    let config: Config =
        toml::from_str(&content).with_context(|| format!("Parsear {}", path.display()))?;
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

/// Configuración efectiva con los valores ya resueltos (CLI > TOML > defaults).
///
/// Se separa de `Args` y de `Config` para que la precedencia pueda probarse
/// sin ejecutar el binario. La validación de rangos ocurre después, sobre los
/// valores de esta estructura, en `validate_settings`.
#[derive(Debug, PartialEq, Clone)]
pub struct EffectiveSettings {
    pub dpi: u32,
    pub quality: u8,
    pub workers: usize,
    pub keep_pdf: bool,
    pub delete_pdf: bool,
    pub invert: bool,
    pub invert_pages: Vec<usize>,
    pub invert_threshold: f32,
    pub grayscale: bool,
    pub threshold: Option<u8>,
    pub brightness: f32,
    pub contrast: f32,
    pub gamma: f32,
    pub max_retries: usize,
}

/// Resuelve la configuración efectiva aplicando la precedencia
/// CLI > TOML > defaults.
///
/// Nota sobre booleanos: los flags de Clap con acción SetTrue solo pueden
/// activarse desde la CLI; un flag ausente no desactiva un valor del TOML.
/// La corrección completa (presencia explícita en ambas direcciones);
/// los tests documentan la semántica actual.
pub fn resolve_settings(args: &crate::cli::Args, config: Option<&Config>) -> EffectiveSettings {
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

/// Valida los valores efectivos de configuración (CLI > TOML > defaults)
/// antes de crear directorios o procesar archivos. Un valor inválido produce
/// un error claro y debe terminar el programa con código de salida no cero;
/// nunca se sustituye silenciosamente por un valor por defecto.
pub fn validate_settings(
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
