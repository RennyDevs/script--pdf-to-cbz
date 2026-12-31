# CBZForge

Convierte archivos PDF a formato **CBZ** (ZIP con imágenes comprimidas), ideal para usar en lectores de cómics como **YACReader**, **Komga**, **Kavita**, **Ubooquity** y similares.

## Características

- ✅ Conversión por lotes de todos los PDFs en un directorio
- ✅ **Entrada por patrón glob**: el primer argumento puede ser un patrón de shell (`cap*`, `capeta/*cap*`, `**/*temp*`) en vez de una ruta; se convierten los PDFs que lo cumplan
- ✅ Procesamiento paralelo (multithreading) configurable con `--workers`
- ✅ **Streaming de páginas con memoria acotada**: las páginas se renderizan en paralelo y se escriben en el CBZ conforme llegan (cola con ventana deslizante), sin retener el documento entero en memoria; el orden de páginas se preserva siempre
- ✅ Compresión automática a formato CBZ
- ✅ **Conservación del PDF original por defecto**: los PDFs nunca se eliminan salvo permiso explícito (`--delete-pdf`), y solo después de publicar el CBZ final
- ✅ Escritura atómica del CBZ (archivo temporal + rename): un fallo no deja CBZ parciales ni trunca el destino
- ✅ Sobrescritura forzada de archivos existentes
- ✅ Soporte para PDFs protegidos (se omiten automáticamente)
- ✅ **Inversión de colores (efecto negativo)** en las imágenes de salida
- ✅ **Filtros de calidad de imagen**: escala de grises, binarización blanco/negro y ajuste de brillo/contraste/gamma
- ✅ **Control de DPI por archivo** mediante archivo de configuración (`--dpi-config`)
- ✅ **Configuración mediante archivo TOML** (`cbzforge.toml`) con valores por defecto sobrescribibles por CLI (`--config`); las claves desconocidas se rechazan explícitamente
- ✅ **Precedencia completa CLI > TOML > defaults** también para booleanos: flags `--no-*` (`--no-invert`, `--no-grayscale`, `--no-delete-pdf`, `--no-keep-pdf`) para desactivar valores del TOML sin editar el archivo
- ✅ **Validación temprana de entrada**: verifica los magic bytes `%PDF` antes de renderizar
- ✅ **Manejo de errores por archivo sin detener el lote**: reintentos acotados solo de errores transitorios de E/S (`--max-retries`) y reporte final de fallos con la cadena completa del error (`errores.log`)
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

## Arquitectura interna

Desde la versión 0.2, el código se separó en una **biblioteca interna** (`src/lib.rs`)
y un **adaptador de CLI** (`src/main.rs`). Esto permite probar configuración,
filtros y conversión sin depender de la ejecución del binario:

- **`src/lib.rs`** — punto de entrada de la aplicación (`run()`, `exit_code()`) y
  re-exports de todos los módulos.
- **`src/cli.rs`** — definición de argumentos con Clap (`Args`).
- **`src/config.rs`** — fuentes de configuración (TOML y DPI por archivo), settings efectivos (`ConversionSettings`, `RuntimeSettings`), precedencia y validación.
- **`src/discovery.rs`** — validación de entrada y enumeración determinista de PDFs.
- **`src/image/filters.rs`** — filtros puros de RGB.
- **`src/conversion/pdf.rs`** — apertura de PDFs y renderizado Hayro página a página.
- **`src/conversion/stream.rs`** — pipeline de páginas con cola acotada y backpressure (orden, reintentos de métricas y ventana de memoria).
- **`src/conversion/archive.rs`** — escritura atómica e incremental de CBZ.
- **`src/conversion/pipeline.rs`** — coordinación por PDF, workers y reintentos.
- **`src/reporting.rs`** — progreso, resumen y reporte de fallos.
- **`src/error.rs`** — tipos de error de dominio.

El binario (`src/main.rs`) solo se encarga de parsear argumentos, ejecutar la
biblioteca y mapear el resultado a un código de salida del proceso.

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
│   ├── main.rs            # Adaptador CLI (solo parsea argumentos y llama a la lib)
│   ├── lib.rs             # Biblioteca interna con toda la lógica de negocio
│   ├── cli.rs             # Definición de argumentos Clap (Args)
│   ├── config.rs          # Fuentes TOML/DPI, settings efectivos y validación
│   ├── discovery.rs       # Validación de entrada y enumeración de PDFs
│   ├── image/
│   │   ├── mod.rs
│   │   └── filters.rs     # Filtros puros de RGB
│   ├── conversion/
│   │   ├── mod.rs
│   │   ├── pdf.rs         # Apertura y renderizado Hayro de páginas
│   │   ├── stream.rs      # Pipeline de páginas: cola acotada + orden
│   │   ├── archive.rs     # Escritura atómica e incremental de CBZ (ZIP)
│   │   └── pipeline.rs    # Coordinación por PDF, workers y reintentos
│   ├── reporting.rs       # Progreso, resumen y reporte de fallos
│   └── error.rs           # Tipos de error de dominio
├── color/
│   └── main.py            # Prueba original de inversión de color (Python)
├── target/                # Compilado generado por Cargo
└── readme.md              # Este archivo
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

**Eliminar los PDF originales tras convertir** (por defecto se conservan):

```bash
cargo run --release -- --delete-pdf
```

> **Breaking change (v0.2 en desarrollo):** Previously the PDF was deleted by
default unless `--keep-pdf` was given. Now the PDF is always kept unless
`--delete-pdf` is explicitly requested. `--keep-pdf` is still accepted but is
a no-op (deprecated).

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
cargo run --release -- comics cbzs --dpi 300 --quality 92 --workers 6 --force --invert --grayscale
```

**Entrada por patrón glob** — convierte los PDFs cuyo nombre (o ruta) cumpla el patrón en vez de indicar una ruta concreta:

```bash
cargo run --release -- 'cap*.pdf' cbzs
cargo run --release -- 'capeta/*cap*' cbzs
cargo run --release -- 'capeta*/*temp*' cbzs
cargo run --release -- '**/*cap*.pdf' cbzs
```

### Entrada como patrón glob

Si `<entrada>` contiene comodines (`*`, `?` o `[`), se interpreta como un patrón glob de shell en vez de como ruta literal:

| Comodín  | Significado                                                                       |
|----------|-----------------------------------------------------------------------------------|
| `*`      | Cualquier secuencia de caracteres (incluida la vacía), sin cruzar `/`             |
| `?`      | Exactamente un carácter                                                           |
| `[abc]`  | Un carácter de la clase; `[a-z]` indica rango; `[!abc]` o `[^abc]` lo niega       |
| `**`     | Como componente completo: cruza directorios (búsqueda recursiva)                  |

Reglas del modo glob:

- El patrón se evalúa componente a componente: `cap*` solo inspecciona el directorio actual, mientras que `capeta/*cap*` inspecciona el interior de `capeta/`.
- Las coincidencias que son archivos `.pdf` se convierten; las que son directorios se recursan (se convierten los PDFs que contengan); el resto de archivos se ignora.
- Los comodines no cruzan el separador de ruta; para buscar a cualquier profundidad usa `**` (p. ej. `**/*cap*.pdf`).
- Un patrón inválido (p. ej. un `[` sin cerrar) aborta el lote con un error de configuración; si no hay coincidencias, el lote termina con código 0 (igual que cuando la carpeta no tiene PDFs).
- En Linux/macOS entrecomilla el patrón (`'cap*'`) para que el shell no lo expanda antes de pasárselo al programa; en Windows no es necesario.
- Si un nombre de archivo contiene literalmente `*`, `?` o `[` y quieres tratarlo como ruta, desactiva el modo glob con `--no-glob`.

## Calidad de imagen

Se aplican los filtros en este orden sobre cada página renderizada:

1. **Escala de grises** (`--grayscale`) — convierte a gris con luminancia ponderada.
2. **Brillo / contraste / gamma** (`--brightness`, `--contrast`, `--gamma`) — ajuste vía tabla de búsqueda.
3. **Binarización blanco/negro** (`--threshold <0-255>`) — píxeles con luminancia ≥ umbral se vuelven blancos, el resto negros.
4. **Inversión** (`--invert`) — si está activa, se aplica al final sobre el resultado de los filtros anteriores.

## Opciones de línea de comandos

| Argumento         | Por defecto | Descripción                                          |
|-------------------|-------------|------------------------------------------------------|
| `<entrada>`       | `.`         | Archivo PDF, carpeta o patrón glob (`*`, `?`, `[...]`, `**`) de los PDFs a convertir |
| `--no-glob`       | —           | Interpreta `<entrada>` como ruta literal aunque contenga comodines |
| `<salida>`        | `.`         | Carpeta donde se guardarán los CBZ                   |
| `--dpi`           | `200`       | Resolución en DPI para el renderizado                |
| `--quality`       | `90`        | Calidad de compresión JPEG (1–100)                   |
| `--workers`       | `4`         | Hilos de renderizado de páginas (presupuesto global compartido por todo el lote; ver «Paralelismo y memoria») |
| `--force`         | —           | Sobrescribe CBZs existentes sin preguntar            |
| `--keep-pdf`      | —           | (Obsoleto, no-op) Los PDFs ya se conservan por defecto |
| `--no-keep-pdf`   | —           | Anula un `keep-pdf = true` del TOML (la opción está obsoleta) |
| `--delete-pdf`    | —           | Elimina el PDF original tras publicar el CBZ (permiso explícito) |
| `--no-delete-pdf` | —           | Desactiva el borrado (anula un `delete-pdf = true` del TOML) |
| `--invert`        | —           | Invierte los colores de cada página (efecto negativo)|
| `--no-invert`     | —           | Desactiva la inversión (anula un `invert = true` del TOML) |
| `--invert-pages`  | —           | Páginas específicas a invertir (1-indexed, separadas por coma, ej: `1,3,5`) |
| `--invert-threshold`| `0.0`     | Umbral de brillo (0.0–1.0): solo invierte si la luminancia promedio supera este valor |
| `--grayscale`     | —           | Convierte las páginas a escala de grises sin inversión |
| `--no-grayscale`  | —           | Desactiva la escala de grises (anula un `grayscale = true` del TOML) |
| `--threshold`     | —           | Umbral binarización blanco/negro (0–255)              |
| `--brightness`    | `0`         | Ajuste de brillo en porcentaje (-100 a 100)           |
| `--contrast`      | `1.0`       | Factor de contraste (1.0 = sin cambio)                |
| `--gamma`         | `1.0`       | Corrección gamma (1.0 = sin cambio)                   |
| `--dpi-config`    | —           | Archivo con sobrescritura de DPI por PDF (`nombre.pdf=300`)|
| `--config`        | `cbzforge.toml` | Archivo de configuración TOML con opciones frecuentes (dpi, quality, workers, keep-pdf, invert, etc.) |
| `--max-retries`   | `3`         | Reintentos para errores transitorios de E/S (intentos totales = N + 1); los errores permanentes no se reintentan |

Las opciones booleanas configurables desde TOML siguen la precedencia
**CLI explícito > TOML > default**: `--foo` lo activa, `--no-foo` lo
desactiva (aunque el TOML diga `true`) y combinar `--foo --no-foo` es una
configuración contradictoria que aborta con error. Las claves desconocidas
en el TOML se rechazan con un error de parseo explícito (se informa por
stderr y se continúa con los defaults).

## Comportamiento de los datos

- Los PDFs **se conservan siempre** salvo `--delete-pdf` (CLI) o
  `delete-pdf = true` en `cbzforge.toml`. La eliminación ocurre únicamente
  después de que el CBZ final se ha publicado.
- El CBZ se escribe en un archivo temporal único en el directorio de salida y
  se renombra al destino final; un fallo de escritura no deja un CBZ parcial ni
  afecta al archivo anterior.
- Antes de procesar se validan los valores efectivos (dpi > 0, quality 1–100,
  workers > 0, brillo −100..100, contraste y gamma positivos, umbral de
  inversión 0.0–1.0, páginas de inversión ≥ 1) y se detectan colisiones de
  nombres de CBZ (incluidas las que solo se aprecian ignorando mayúsculas).
- Los errores de recorrido de directorios (permisos, rutas inaccesibles) se
  informan en stderr en lugar de descartarse.
- El proceso termina con código de salida distinto de cero si hubo errores de
  conversión o de recorrido.

## Reintentos y clasificación de errores

Cada PDF se procesa con una política de reintentos acotada (`--max-retries`,
default 3; los intentos totales son N + 1). Solo se reintentan los errores
**recuperables** (fallos transitorios de E/S: archivos en uso, montajes de
red, bloqueos temporales), con un backoff corto entre intentos (50 ms por
intento, tope 200 ms). Los errores **permanentes** no se repiten porque son
deterministas para la misma entrada:

- configuración inválida o contradictoria;
- archivo que no es un PDF (magic bytes) o PDF dañado/no interpretable;
- PDF protegido/cifrado no soportado;
- fallos de escritura del CBZ (ZIP) o de codificación JPEG.

Cada reintento se informa por stderr indicando el intento actual, el total y
el error; si todos los intentos fallan, `errores.log` conserva la cadena
completa del último error.

## Paralelismo y memoria

`--workers` es el **presupuesto global de hilos de renderizado** compartido
por todo el lote (no se crea un pool por PDF):

- Un pool de `--workers` hilos **coordina los PDFs** del lote en paralelo;
  el hilo de cada PDF ejecuta además el consumidor que escribe su CBZ.
- Un segundo pool de `--workers` hilos **renderiza las páginas** de todos los
  PDFs a la vez. Con un solo PDF grande, todo el presupuesto se dedica a sus
  páginas; con lotes, el renderizado se reparte entre los PDFs activos.
- En régimen el programa usa hasta ~2×`--workers` hilos activos (más un hilo
  productor aparcado por PDF en curso). Más workers no siempre es más rápido:
  el cuello de botella suele ser el renderizado de páginas.

**Memoria acotada por PDF**: cada PDF mantiene como mucho
`min(2 × --workers, 32)` páginas "en vuelo" (renderizándose, en la cola o
esperando su turno de escritura) gracias a una ventana deslizante con
backpressure. La memoria del pipeline no crece con el número total de páginas
de un documento grande; el orden de las páginas se preserva aunque se
rendericen fuera de orden.

**Cachés de Hayro** (`RenderCache`): no son `Send`/`Sync` (internamente usan
`Rc<RefCell<_>>`), así que no pueden compartirse entre hilos. En modo paralelo
se crea una caché por página y en modo serie una caché por PDF (su uso
previsto); los settings de renderizado sí se comparten por PDF.

**Formato de salida**: se mantiene JPEG dentro del CBZ (ZIP de imágenes) con
compresión `Deflated`, sin cambios respecto a versiones anteriores.

## Rendimiento

El proyecto incluye pruebas de rendimiento representativas (PDF pequeño,
PDF grande, páginas de alta resolución y lote de PDFs pequeños) que miden
tiempo, throughput y memoria máxima aproximada del pipeline:

```bash
cargo test --release --test performance -- --ignored --nocapture
```

Cada ejecución añade un bloque con marca de tiempo a `perf.log` en la raíz
del proyecto (histórico conservado). Las métricas de memoria son:
`peak_pipeline_bytes` (pico de bytes de JPEG en vuelo, portable) y
`rss_actual` (RSS del proceso, disponible en Linux).

## Licencia

MIT
