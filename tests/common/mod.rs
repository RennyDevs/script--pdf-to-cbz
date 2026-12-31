//! Utilidades compartidas por los tests de integración: directorios temporales
//! únicos, ejecución del binario y generación de fixtures PDF mínimos
//! reproducibles.
//!
//! Los fixtures NO son archivos binarios distribuidos: cada PDF se construye
//! en tiempo de ejecución con `build_pdf`, de modo que son pequeños,
//! deterministas y redistribuibles (sin documentos con derechos de autor).
//!
//! Cada archivo de test (`tests/*.rs`) compila este módulo por su cuenta, y no
//! todos usan el mismo subconjunto de helpers (p. ej. `performance.rs` solo
//! necesita `build_pdf`/`temp_dir`). Se permite dead_code a nivel de módulo
//! para que los helpers que un binario concreto no utilice no generen ruido.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Crea (limpiando previamente) un directorio temporal único por test.
pub fn temp_dir(tag: &str) -> PathBuf {
    let seq = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "cbzforge-it-{}-{}-{}",
        tag,
        std::process::id(),
        seq
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("crear directorio temporal");
    dir
}

/// Salida de ejecutar el binario.
pub struct Output {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Ejecuta el binario `cbzforge` con `dir` como directorio de trabajo
/// (evita que un `cbzforge.toml` ajeno al test influya en el resultado).
pub fn run(dir: &Path, args: &[&str]) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_cbzforge"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("ejecutar el binario cbzforge");
    Output {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// Construye un PDF mínimo válido con `page_count` páginas.
///
/// Cada página tiene un MediaBox de 200x200 pt y dibuja un rectángulo gris
/// de 160x160 pt. Si `fill` es `Some`, el rectángulo se pinta con ese color
/// (en 0-255 por canal); si es `None`, se usa el color de relleno por defecto
/// del PDF (negro). La estructura sigue la especificación básica de PDF 1.4:
/// catálogo, árbol de páginas, objetos de página y streams de contenido con
/// tabla xref y offsets correctos.
pub fn build_pdf(page_count: usize, fill: Option<(u8, u8, u8)>) -> Vec<u8> {
    assert!(page_count >= 1, "el fixture necesita al menos una página");

    let kids: Vec<String> = (0..page_count).map(|i| format!("{} 0 R", 3 + 2 * i)).collect();
    let mut objects: Vec<(u32, Vec<u8>)> = Vec::new();
    objects.push((1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()));
    objects.push((
        2,
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            page_count
        )
        .into_bytes(),
    ));
    for i in 0..page_count {
        let (page_id, content_id) = (3 + 2 * i as u32, 4 + 2 * i as u32);
        objects.push((
            page_id,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> /Contents {} 0 R >>",
                content_id
            )
            .into_bytes(),
        ));
        let rg = match fill {
            Some((r, g, b)) => format!(
                "{} {} {} rg\n",
                r as f32 / 255.0,
                g as f32 / 255.0,
                b as f32 / 255.0
            ),
            None => String::new(),
        };
        let data = format!("{}20 20 160 160 re\nf\n", rg);
        objects.push((
            content_id,
            format!("<< /Length {} >>\nstream\n{}endstream", data.len(), data).into_bytes(),
        ));
    }

    let mut pdf: Vec<u8> = b"%PDF-1.4\n".to_vec();
    let mut offsets: Vec<usize> = Vec::new();
    for (id, body) in &objects {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", id).as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref_offset = pdf.len();
    let size = objects.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", size).as_bytes());
    for off in &offsets {
        pdf.extend_from_slice(format!("{:010} 00000 n \n", off).as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            size, xref_offset
        )
        .as_bytes(),
    );
    pdf
}
