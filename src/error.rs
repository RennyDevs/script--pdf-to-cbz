//! Tipos de error de dominio para CBZForge.
//!
//! Se usan para clasificar fallos y decidir recuperación (reintentos) y
//! códigos de salida sin depender exclusivamente de `anyhow`. El resto del
//! código conserva `anyhow::Error` como portador de la cadena de errores
//! subyacentes (`AppError::source`); este módulo añade la semántica de
//! dominio que ayuda a decidir si recuperar o salir.

use std::fmt;

/// Categoría de error para decidir recuperación y código de salida.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorKind {
    /// Error de configuración (CLI o TOML inválidos, contradicciones).
    Config,
    /// Error de entrada/salida (leer, escribir, eliminar o renombrar
    /// archivos).
    Io,
    /// Error al abrir o interpretar un PDF (inválido, dañado o cifrado no
    /// soportado).
    Pdf,
    /// Error al codificar una página como JPEG.
    Encoding,
    /// Error al escribir el CBZ (ZIP) o al publicarlo con rename.
    Archive,
    /// Colisión de nombres de salida.
    Collision,
    /// Error marcado explícitamente como transitorio (reintentable).
    Transient,
}

impl ErrorKind {
    pub fn as_str(&self) -> &str {
        match self {
            ErrorKind::Config => "configuración",
            ErrorKind::Io => "entrada/salida",
            ErrorKind::Pdf => "PDF",
            ErrorKind::Encoding => "codificación",
            ErrorKind::Archive => "archivo CBZ",
            ErrorKind::Collision => "colisión de salida",
            ErrorKind::Transient => "transitorio",
        }
    }

    /// Si los errores de esta categoría pueden reintentarse.
    ///
    /// Solo `Io` (estado transitorio del sistema de archivos: archivos en
    /// uso, montajes de red, bloqueos temporales) y `Transient` son
    /// reintentables. El resto es determinista para la misma entrada y
    /// estado: reintentar repetiría idénticamente el mismo fallo (PDF
    /// inválido, cifrado no soportado, configuración inválida, colisiones,
    /// fallos de escritura o codificación).
    pub fn is_retryable(&self) -> bool {
        matches!(self, ErrorKind::Io | ErrorKind::Transient)
    }

    /// Código de salida sugerido para este tipo de error.
    pub fn exit_code(&self) -> i32 {
        match self {
            ErrorKind::Config => 1,
            ErrorKind::Io => 1,
            ErrorKind::Pdf => 1,
            ErrorKind::Encoding => 1,
            ErrorKind::Archive => 1,
            ErrorKind::Collision => 1,
            ErrorKind::Transient => 1,
        }
    }
}

/// Error de dominio con contexto legible y cadena subyacente opcional.
#[derive(Debug)]
pub struct AppError {
    pub kind: ErrorKind,
    pub source: Option<anyhow::Error>,
    pub context: String,
}

impl AppError {
    pub fn new(kind: ErrorKind, context: impl Into<String>) -> Self {
        AppError {
            kind,
            source: None,
            context: context.into(),
        }
    }

    pub fn with_source(
        kind: ErrorKind,
        source: impl Into<anyhow::Error>,
        context: impl Into<String>,
    ) -> Self {
        AppError {
            kind,
            source: Some(source.into()),
            context: context.into(),
        }
    }

    /// Mensaje completo con la cadena de causas subyacentes (contexto más
    /// cada error fuente encadenado). Se usa en stderr y en el reporte de
    /// fallos para no descartar información del error original.
    pub fn full_message(&self) -> String {
        match &self.source {
            None => self.context.clone(),
            Some(source) => {
                let mut message = self.context.clone();
                for cause in source.chain() {
                    let text = cause.to_string();
                    if !message.ends_with(&text) {
                        message.push_str(": ");
                        message.push_str(&text);
                    }
                }
                message
            }
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.context)
    }
}

impl std::error::Error for AppError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_ref()
            .map(|e| e.as_ref() as &dyn std::error::Error)
    }
}

/// Resultado tipado de la biblioteca.
pub type Result<T> = std::result::Result<T, AppError>;