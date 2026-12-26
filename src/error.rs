//! Tipos de error de dominio para CBZForge.
//!
//! Se usan para clasificar fallos y decidir códigos de salida sin depender
//! exclusivamente de `anyhow`. El resto del código sigue usando
//! `anyhow::Result` para propagación; este módulo solo añade semántica de
//! dominio cuando ayuda a decidir recuperación o salida.

use std::fmt;

/// Categoría de error para decidir recuperación y código de salida.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorKind {
    /// Error de configuración (CLI o TOML inválidos).
    Config,
    /// Error de entrada/salida (archivo no encontrado, permisos, etc.).
    Io,
    /// Error al abrir o interpretar un PDF.
    Pdf,
    /// Error al escribir el CBZ.
    Archive,
    /// Colisión de nombres de salida.
    Collision,
    /// Error transitorio de conversión (reintentable).
    Transient,
}

/// Error de dominio con contexto legible.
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
        source: anyhow::Error,
        context: impl Into<String>,
    ) -> Self {
        AppError {
            kind,
            source: Some(source),
            context: context.into(),
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.context, self.kind.as_str())
    }
}

impl std::error::Error for AppError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_ref()
            .map(|e| e.as_ref() as &dyn std::error::Error)
    }
}

impl ErrorKind {
    pub fn as_str(&self) -> &str {
        match self {
            ErrorKind::Config => "configuración",
            ErrorKind::Io => "entrada/salida",
            ErrorKind::Pdf => "PDF",
            ErrorKind::Archive => "archivo CBZ",
            ErrorKind::Collision => "colisión de salida",
            ErrorKind::Transient => "transitorio",
        }
    }

    /// Código de salida sugerido para este tipo de error.
    pub fn exit_code(&self) -> i32 {
        match self {
            ErrorKind::Config => 1,
            ErrorKind::Io => 1,
            ErrorKind::Pdf => 1,
            ErrorKind::Archive => 1,
            ErrorKind::Collision => 1,
            ErrorKind::Transient => 1,
        }
    }
}

/// Resultado tipado de la biblioteca.
pub type Result<T> = std::result::Result<T, AppError>;
