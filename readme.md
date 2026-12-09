# CBZForge

Convierte archivos PDF a formato **CBZ** (ZIP con imágenes comprimidas), ideal para usar en lectores de cómics como **YACReader**, **Komga**, **Kavita**, **Ubooquity** y similares.

## Características

- ✅ Conversión por lotes de todos los PDFs en un directorio
- ✅ Procesamiento paralelo (multithreading) configurable
- ✅ Compresión automática a formato CBZ
- ✅ Eliminación opcional del PDF original tras la conversión
- ✅ Sobrescritura forzada de archivos existentes
- ✅ Soporte para PDFs protegidos (se omiten automáticamente)
- ✅ **Inversión de colores (efecto negativo)** en las imágenes de salida
- ✅ Barra de progreso y registro detallado de actividades (logging)

## Requisitos

- **Rust 1.92+**
- No se necesita instalar Poppler ni `pdftoppm`: el renderizado PDF está integrado mediante Hayro y se compila junto con el programa.

## Instalación

Compila el programa con Cargo:

```bash
cargo build --release
```

El binario quedará en `target/release/cbzforge`.

## Uso

```bash
cargo run --release -- <entrada> <salida> [opciones]
```

Los archivos CBZ convertidos aparecerán en la carpeta de salida.

### Estructura de directorios

```
cbzforge/
├── Cargo.toml
├── Cargo.lock
├── src/
│   └── main.rs         # Programa principal (Rust)
├── color/
│   └── main.py         # Prueba original de inversión de color (Python)
├── target/             # Compilado generado por Cargo
└── readme.md           # Este archivo
```

### Ejemplos

**Uso básico** — convierte todos los PDFs en la carpeta actual:

```bash
cargo run --release
```

**Especificar directorios de entrada y salida**:

```bash
cargo run --release -- mis_pdfs mis_cbzs
```

**Ajustar calidad y resolución**:

```bash
cargo run --release -- --dpi 300 --quality 95
```

**Procesar con 8 workers en paralelo**:

```bash
cargo run --release -- --workers 8
```

**No eliminar los PDF originales**:

```bash
cargo run --release -- --keep-pdf
```

**Sobrescribir CBZs existentes sin preguntar**:

```bash
cargo run --release -- --force
```

**Invertir los colores de las páginas (efecto negativo)**:

```bash
cargo run --release -- --invert
```

**Combinar varias opciones**:

```bash
cargo run --release -- comics cbzs --dpi 300 --quality 92 --workers 6 --force --keep-pdf --invert
```

## Opciones de línea de comandos

| Argumento         | Por defecto | Descripción                                          |
|-------------------|-------------|------------------------------------------------------|
| `<entrada>`       | `.`         | Archivo PDF o carpeta con los PDFs a convertir       |
| `<salida>`        | `.`         | Carpeta donde se guardarán los CBZ                   |
| `--dpi`           | `200`       | Resolución en DPI para el renderizado                |
| `--quality`       | `90`        | Calidad de compresión JPEG (1–100)                   |
| `--workers`       | `4`         | Número de workers en paralelo                        |
| `--force`         | —           | Sobrescribe CBZs existentes sin preguntar            |
| `--keep-pdf`      | —           | Conserva el PDF original después de convertir        |
| `--invert`        | —           | Invierte los colores de cada página (efecto negativo)|

## Licencia

MIT
