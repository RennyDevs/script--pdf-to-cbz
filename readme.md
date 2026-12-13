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
- ✅ **Filtros de calidad de imagen**: escala de grises, binarización blanco/negro y ajuste de brillo/contraste/gamma
- ✅ **Control de DPI por archivo** mediante archivo de configuración (`--dpi-config`)
- ✅ **Configuración mediante archivo TOML** (`cbzforge.toml`) con valores por defecto sobrescribibles por CLI (`--config`)
- ✅ **Validación temprana de entrada**: verifica los magic bytes `%PDF` antes de renderizar
- ✅ **Manejo de errores por archivo sin detener el lote**: reintentos automáticos (`--max-retries`) y reporte final de fallos (`errores.log`)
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

**Convertir a escala de grises (sin inversión)**:

```bash
cargo run --release -- --grayscale
```

**Binarización blanco/negro** (útil para cómics en blanco y negro):

```bash
cargo run --release -- --threshold 128
```

**Ajustar brillo, contraste y gamma**:

```bash
cargo run --release -- --brightness 10 --contrast 1.2 --gamma 0.9
```

**Sobrescribir DPI para un PDF concreto** mediante archivo de configuración:

`dpi.config`:
```
mi_archivo.pdf=300
otro.pdf=150
```

```bash
cargo run --release -- --dpi-config dpi.config
```

**Combinar varias opciones**:

```bash
cargo run --release -- comics cbzs --dpi 300 --quality 92 --workers 6 --force --keep-pdf --invert --grayscale
```

## Calidad de imagen

Se aplican los filtros en este orden sobre cada página renderizada:

1. **Escala de grises** (`--grayscale`) — convierte a gris con luminancia ponderada.
2. **Brillo / contraste / gamma** (`--brightness`, `--contrast`, `--gamma`) — ajuste vía tabla de búsqueda.
3. **Binarización blanco/negro** (`--threshold <0-255>`) — píxeles con luminancia ≥ umbral se vuelven blancos, el resto negros.
4. **Inversión** (`--invert`) — si está activa, se aplica al final sobre el resultado de los filtros anteriores.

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
| `--grayscale`     | —           | Convierte las páginas a escala de grises sin inversión |
| `--threshold`     | —           | Umbral binarización blanco/negro (0–255)              |
| `--brightness`    | `0`         | Ajuste de brillo en porcentaje (-100 a 100)           |
| `--contrast`      | `1.0`       | Factor de contraste (1.0 = sin cambio)                |
| `--gamma`         | `1.0`       | Corrección gamma (1.0 = sin cambio)                   |
| `--dpi-config`    | —           | Archivo con sobrescritura de DPI por PDF (`nombre.pdf=300`)|
| `--config`        | `cbzforge.toml` | Archivo de configuración TOML con opciones frecuentes (dpi, quality, workers, keep-pdf, invert, etc.) |
| `--max-retries`   | `3`         | Número máximo de reintentos para PDFs que fallen por error transitorio |
| `--invert-pages`  | —           | Páginas específicas a invertir (1-indexed, separadas por coma, ej: `1,3,5`) |
| `--invert-threshold`| `0.0`     | Umbral de brillo (0.0–1.0): solo invierte si la luminancia promedio supera este valor |

## Licencia

MIT
