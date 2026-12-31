//! Definición de la CLI con Clap y conversión de argumentos a configuración.

use clap::{Parser, ArgAction};
use std::path::PathBuf;

/// Argumentos de línea de comandos de CBZForge.
///
/// Es una de las tres fuentes de configuración (CLI, TOML, defaults); las
/// opciones booleanas configurables desde TOML aceptan negación explícita
/// (`--no-foo`) para poder desactivar un valor del TOML sin editar el
/// archivo. La precedencia CLI > TOML > defaults se resuelve en
/// `crate::config::resolve_settings`.
#[derive(Parser, Debug, Clone)]
#[command(author, version, about = "Convierte archivos PDF a CBZ")]
pub struct Args {
    /// Archivo PDF, carpeta o patrón glob de entrada (default: directorio
    /// actual). Si contiene comodines (`*`, `?` o `[`) se interpreta como
    /// patrón glob salvo que se indique `--no-glob`.
    #[arg(index = 1)]
    pub input: Option<PathBuf>,

    /// Desactiva la interpretación de la entrada como patrón glob. Útil si
    /// un nombre de archivo contiene literalmente `*`, `?` o `[` y se quiere
    /// tratar como ruta.
    #[arg(long = "no-glob", action = ArgAction::SetTrue)]
    pub no_glob: bool,

    /// Carpeta de salida para los CBZ (default: directorio actual).
    /// Si se especifica, se crea si no existe.
    #[arg(index = 2)]
    pub output: Option<PathBuf>,

    #[arg(long = "dpi")]
    pub dpi: Option<u32>,

    #[arg(long = "quality")]
    pub quality: Option<u8>,

    /// Hilos de renderizado de páginas (presupuesto global compartido por
    /// todo el lote: coordina los PDFs y renderiza sus páginas; la cola de
    /// cada PDF retiene como mucho min(2×workers, 32) páginas).
    #[arg(long = "workers")]
    pub workers: Option<usize>,

    /// Sobrescribir CBZ de salida si ya existe.
    #[arg(long = "force", action = ArgAction::SetTrue)]
    pub force: bool,

    /// (Obsoleto, se ignora) Los PDFs se conservan por defecto; usa
    /// --delete-pdf para eliminar el original de forma explícita.
    #[arg(long = "keep-pdf", action = ArgAction::SetTrue)]
    pub keep_pdf: bool,

    /// Anula un `keep-pdf = true` del TOML. La opción está obsoleta y es un
    /// no-op: los PDFs se conservan por defecto.
    #[arg(long = "no-keep-pdf", action = ArgAction::SetTrue)]
    pub no_keep_pdf: bool,

    /// Eliminar el PDF original después de crear el CBZ. Por defecto los
    /// PDFs se conservan; esta opción es el permiso explícito para borrarlos.
    #[arg(long = "delete-pdf", action = ArgAction::SetTrue)]
    pub delete_pdf: bool,

    /// Desactiva el borrado del original (anula un `delete-pdf = true` del
    /// TOML).
    #[arg(long = "no-delete-pdf", action = ArgAction::SetTrue)]
    pub no_delete_pdf: bool,

    /// Invierte los colores de cada página (efecto negativo) antes de comprimir
    #[arg(long = "invert", action = ArgAction::SetTrue)]
    pub invert: bool,

    /// Desactiva la inversión de colores (anula un `invert = true` del
    /// TOML).
    #[arg(long = "no-invert", action = ArgAction::SetTrue)]
    pub no_invert: bool,

    /// Páginas específicas a invertir (1-indexed, separadas por coma, ej: 1,3,5).
    /// Si se omite con --invert, se aplican a todas las páginas.
    #[arg(long = "invert-pages", value_delimiter = ',')]
    pub invert_pages: Vec<usize>,

    /// Umbral de brillo (0.0-1.0): solo invierte si la luminancia promedio de la
    /// página supera este valor.
    #[arg(long = "invert-threshold")]
    pub invert_threshold: Option<f32>,

    /// Convierte las páginas a escala de grises sin invertir los colores.
    #[arg(long = "grayscale", action = ArgAction::SetTrue)]
    pub grayscale: bool,

    /// Desactiva la escala de grises (anula un `grayscale = true` del
    /// TOML).
    #[arg(long = "no-grayscale", action = ArgAction::SetTrue)]
    pub no_grayscale: bool,

    /// Umbral de binarización blanco/negro (0-255). Los píxeles con luminancia
    /// >= umbral se vuelven blancos, el resto negros. Desactivado por defecto.
    #[arg(long = "threshold")]
    pub threshold: Option<u8>,

    /// Ajuste de brillo en porcentaje (-100..=100, 0 = sin cambio).
    #[arg(long = "brightness")]
    pub brightness: Option<f32>,

    /// Factor de contraste (1.0 = sin cambio; >1 aumenta el contraste).
    #[arg(long = "contrast")]
    pub contrast: Option<f32>,

    /// Corrección gamma (1.0 = sin cambio; >1 aclara medios tonos, <1 los oscurece).
    #[arg(long = "gamma")]
    pub gamma: Option<f32>,

    /// Archivo de configuración con sobrescritura de DPI por PDF
    /// (formato: `nombre.pdf=300`, una entrada por línea).
    #[arg(long = "dpi-config")]
    pub dpi_config: Option<PathBuf>,

    /// Archivo de configuración TOML con opciones frecuentes
    /// (dpi, quality, workers, keep-pdf, invert, etc.).
    #[arg(long = "config", default_value = "cbzforge.toml")]
    pub config: PathBuf,

    /// Número máximo de reintentos para un PDF que falle por error
    /// transitorio de E/S. Los intentos totales son max-retries + 1; los
    /// errores permanentes (PDF inválido, configuración) no se reintentan.
    #[arg(long = "max-retries")]
    pub max_retries: Option<usize>,
}

impl Default for Args {
    /// Valores "sin especificar" para construir argumentos en tests.
    /// `config` refleja el default real de Clap (`cbzforge.toml`).
    fn default() -> Self {
        Args {
            input: None,
            output: None,
            no_glob: false,
            dpi: None,
            quality: None,
            workers: None,
            force: false,
            keep_pdf: false,
            no_keep_pdf: false,
            delete_pdf: false,
            no_delete_pdf: false,
            invert: false,
            no_invert: false,
            invert_pages: Vec::new(),
            invert_threshold: None,
            grayscale: false,
            no_grayscale: false,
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
