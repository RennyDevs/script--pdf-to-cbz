# Roadmap integral de mejoras para CBZForge

## Objetivo

Guiar la evolución de CBZForge desde una herramienta funcional concentrada en
`src/main.rs` hasta un proyecto mantenible, seguro frente a fallos, probado y
fácil de distribuir.

El plan consolida las mejoras funcionales, de arquitectura, robustez,
rendimiento, pruebas y distribución discutidas para el proyecto. No implica
implementar todas las ideas de una sola vez: cada fase tiene entregables y
criterios de aceptación para permitir cambios pequeños y verificables.

## Principios de trabajo

- Priorizar integridad de los archivos del usuario y comportamiento predecible.
- Mantener la CLI y el formato de configuración compatibles salvo decisión
  explícita y documentada.
- Separar responsabilidades sin crear abstracciones que el proyecto no
  necesite.
- Añadir tests junto con cada cambio de comportamiento.
- Medir el rendimiento antes de optimizarlo.
- Mantener el proyecto utilizable con Cargo aunque se añadan paquetes binarios.
- No borrar ni sustituir originales hasta que el CBZ final esté completo.

## Estado de referencia

La revisión inicial encontró la mayor parte de la implementación en
`src/main.rs`. En esa versión ya estaban presentes varias capacidades que
aparecían como propuestas pendientes en el documento anterior:

- procesamiento paralelo;
- renderizado de páginas a memoria, sin directorio temporal de imágenes;
- inversión de páginas selectiva y condicionada por luminancia;
- filtros de escala de grises, brillo, contraste, gamma y binarización;
- DPI por PDF y configuración TOML;
- validación de magic bytes PDF;
- reintentos, progreso y reporte de errores.

Estas capacidades deben tratarse como existentes, pero necesitan tests y
revisión de sus límites. El estado actual del código puede haber cambiado desde
esa lectura; confirmar cada punto antes de empezar su fase. La propuesta de
formatos de salida alternativos queda como ampliación futura, no como requisito
para una primera versión profesional.

## Prioridad general

1. Integridad de datos, validación y errores.
2. Tests y separación de responsabilidades.
3. Configuración final tipada y CLI predecible.
4. Memoria y paralelismo controlados.
5. Documentación, automatización y distribución.
6. Formatos o metadatos adicionales, solo si existe una necesidad concreta.

---

## Fase 1: definir comportamiento y proteger los datos

> **Estado: IMPLEMENTADA.** Los cinco puntos se implementaron en `src/main.rs`
> y el `readme.md` se actualizó para reflejar el nuevo contrato.

### 1.1 Especificar las operaciones destructivas — HECHO

Se adoptó la opción más segura: **el PDF original se conserva por defecto** y
la eliminación requiere permiso explícito.

- Nuevo flag `--delete-pdf` (CLI) y clave `delete-pdf` en `cbzforge.toml`
  (alias `delete_pdf`): único modo de autorizar el borrado del original.
- `--keep-pdf` y `keep-pdf` en TOML se mantienen aceptados pero son un **no-op**
  obsoleto (documentado como tal en la ayuda de CLI y el readme), para no romper
  invocaciones existentes durante la transición.
- Combinar `keep-pdf` con `delete-pdf` se trata como configuración
  contradictoria y aborta con error.
- Breaking change avisado en `readme.md` (sección "Comportamiento de los datos"
  y nota en los ejemplos); la ayuda de CLI y la tabla de opciones describen el
  nuevo comportamiento.

### 1.2 Escribir el CBZ de forma atómica — HECHO

La escritura directa al destino se sustituyó por la función
`write_cbz_atomic(temp, final, imágenes)`:

1. Crea un temporal único en el mismo directorio del CBZ final
   (`temp_cbz_path`: nombre oculto `.stem.cbz.<pid>.<seq>.tmp` con contador
   atómico global, único por trabajo incluso con conversiones concurrentes).
2. Escribe todas las entradas y llama a `zip.finish()`, que cierra el archivo y
   verifica la escritura.
3. Solo si la escritura terminó sin error, retira el destino existente (caso
   `--force`) y renombra el temporal al nombre final con `fs::rename`.
4. El PDF original se elimina únicamente después del rename exitoso y solo si
   `delete_pdf` está activo.
5. Si falla la escritura o el rename, el temporal se elimina sin ocultar el
   error original (los fallos de limpieza se informan por stderr pero no
   sustituyen al error); el nombre final nunca queda truncado ni parcial.

### 1.3 Resolver colisiones de nombres de salida — HECHO

Se eligió la política de **abortar el lote** con diagnóstico explícito.

- `detect_output_collisions(&pdfs)` se ejecuta en `main` antes de crear el
  directorio de salida o procesar nada: agrupa las entradas por el stem del CBZ
  normalizado a minúsculas, de modo que también detecta colisiones que solo se
  aprecian ignorando mayúsculas/minúsculas (sistemas de archivos insensibles al
  caso).
- Si hay conflicto, el programa aborta con un mensaje que enumera cada grupo de
  entradas en conflicto y termina con código de salida no cero.
- Ningún worker escribe el mismo destino y el resultado no depende del orden de
  ejecución: el lote entero se detiene.
- Tests unitarios cubren: mismo stem en subdirectorios distintos, colisión por
  caso (`libro.pdf` vs `LIBRO.pdf`) y ausencia de colisión con nombres
  distintos.

### 1.4 Validar argumentos y configuración — HECHO

Nueva función `validate_settings(...)` que recibe los valores **efectivos**
(resueltos con precedencia CLI > TOML > defaults) y se ejecuta en `main` antes
de crear directorios o procesar archivos:

- `dpi > 0` (incluidos los DPI por archivo de `--dpi-config`, que ahora también
  rechazan `0` al parsearse);
- `quality` entre 1 y 100;
- `workers > 0`;
- brillo entre -100 y 100 (y finito, no NaN);
- contraste positivo y finito;
- gamma positivo y finito;
- umbral de inversión entre 0.0 y 1.0 (y finito);
- páginas de inversión ≥ 1 (numeración 1-indexed);
- `threshold` queda cubierto por su tipo `u8` (0–255), documentado en el código.

Un valor inválido produce un error claro en stderr y `exit(1)`; nunca se
convierte silenciosamente en un default. Tests unitarios cubren cada rango,
los bordes (1, 100, -100, 100, 0.0, 1.0) y los valores NaN.

### 1.5 Hacer explícitos los errores de recorrido y lectura — HECHO

`find_pdfs` ahora devuelve `Result<(Vec<PathBuf>, Vec<String>)>`:

- La entrada se comprueba con `fs::metadata`: si no existe o no es accesible, es
  un error fatal con mensaje claro (antes se ignoraba en silencio).
- Si la entrada es un archivo sin extensión `.pdf`, se reporta error en vez de
  devolver una lista vacía silenciosa.
- Los errores de `WalkDir` (permisos, rutas inaccesibles) ya no se descartan con
  `filter_map(|e| e.ok())`: se recopilan como diagnósticos, se informan por
  stderr y se contabilizan en el resumen final.
- El tipo de entrada se comprueba explícitamente (`file_type().is_file()`).
- La extensión `.pdf` se acepta sin distinguir mayúsculas/minúsculas
  (`eq_ignore_ascii_case`).
- El orden sigue siendo determinista (`sort` por ruta).
- El chequeo de magic bytes se mantiene como validación temprana y su
documentación aclara que **no** es una validación completa del formato PDF.

Además, el proceso ahora termina con código de salida no cero si el lote tuvo
errores de conversión o de recorrido (antes devolvía éxito siempre).

### Criterios de aceptación

- [x] Un fallo al escribir no deja un CBZ final parcial (escritura atómica con
      temporal + rename, limpieza al fallar).
- [x] El PDF original se elimina únicamente después de publicar el CBZ final
      (y solo con `--delete-pdf` explícito).
- [x] Las colisiones se detectan antes de escribir (abortan el lote completo).
- [x] Configuración inválida y errores de recorrido quedan visibles (stderr +
      código de salida no cero).
- [x] El comportamiento destructivo está documentado (readme, ayuda de CLI,
      claves TOML) y cubierto por tests unitarios de colisiones y validación.
      Pendiente: pruebas de integración del flujo completo (Fase 2.3).

---

## Fase 2: establecer tests y contratos observables

> **Estado: IMPLEMENTADA.** Los cuatro puntos se cubren con tests unitarios en
> `src/main.rs` (Fase 2.1 y 2.2) y tests de proceso en `tests/` (Fase 2.3 y
> 2.4): `tests/common/mod.rs` (utilidades y generador de fixtures),
> `tests/conversion.rs` y `tests/cli.rs`. Para que la precedencia fuera
> testeable sin ejecutar el binario, la resolución de valores se extrajo de
> `main` a una función pura `resolve_settings(&Args, Option<&Config>) ->
> EffectiveSettings` (mismo comportamiento que antes; la separación en
> módulos completos sigue siendo la Fase 3). Los fixtures PDF se generan en
> tiempo de ejecución: son pequeños, deterministas y redistribuibles.

### 2.1 Crear una base de tests unitarios — HECHO

Tests en el módulo `tests` de `src/main.rs` sobre las funciones puras de
imagen, comprobando resultados y bordes (no solo constantes):

- `to_grayscale`: valor ponderado conocido (100,150,200 → 140), conservación
  del negro/blanco puro y el invariante “el gris queda entre el canal mínimo
  y máximo y los canales quedan iguales”.
- `adjust_brightness_contrast_gamma`: identidad con valores neutros sobre los
  256 niveles; saturación a 0/255 con brillo ±100; contraste 0 colapsa al
  punto medio (127); dirección del gamma en medios tonos (gamma 2 aclara 128
  → 180, gamma 0.5 oscurece → 64).

  El test de identidad destapó un problema real: la aritmética f32 de la LUT
  (`(v - 0.5) * contraste + 0.5`) no recupera `v` exactamente para todos los
  niveles con parámetros neutros (en Linux, `lut[i] = i-1` para i en 1..63;
  en Windows el redondeo difiere). Se endureció la función con un
  cortocircuito: si brillo == 0, contraste == 1 y gamma == 1 se devuelve la
  imagen sin cambios, haciendo el contrato exacto en todas las plataformas.
  En producción el cambio es neutro: `render_page` ya omitía la llamada con
  parámetros neutros.
- `binarize`: valores justo debajo (127), iguales (128) y encima (129) del
  umbral 128, incluyendo la frontera `>=` (igual al umbral → blanco); umbrales
  extremos 0 y 255.
- `average_luminance` / `meets_threshold`: extremos 0.0 y 1.0, gris medio,
  buffer vacío (contrato: 0.0), umbral 0 siempre verdadero y comparación
  estricta (luminancia exactamente igual al umbral no cumple).
- `invert_colors_preserving_range`: canal de dos tonos invierte conservando
  el rango (0↔255, 10↔200), canales uniformes intactos, imagen uniforme sin
  cambios y buffer vacío → salida vacía (contrato con dimensiones 0x0).

Además se corrigió la documentación de `--gamma` (el código aplica
`v^(1/gamma)`: gamma > 1 aclara medios tonos, < 1 los oscurece); el texto de
la ayuda y el docstring decían lo contrario que el comportamiento real.

### 2.2 Probar configuración y precedencia — HECHO

Nueva función pura `resolve_settings` + `EffectiveSettings` (estructura con
los valores ya resueltos) y `impl Default for Args` para construir argumentos
en tests. Cobertura:

- `load_config`: archivo ausente → `Ok(None)` (no es error); TOML vacío →
  todos los campos `None`; TOML válido con alias (`keep-pdf`, `delete-pdf`,
  `invert-pages`, `invert-threshold`); TOML inválido (tipo equivocado) →
  error. Hallazgo: serde **ignora** las claves desconocidas (no hay
  `deny_unknown_fields`), así que un typo en el TOML pasa desapercibido; el
  test documenta el comportamiento actual y el endurecimiento queda como
  candidata para la Fase 4 (config tipada).
- `parse_dpi_config`: archivo ausente → mapa vacío; entradas válidas con
  comentarios, líneas en blanco y líneas sin `=` ignoradas; DPI 0 y DPI no
  numérico → error.
- Precedencia: defaults (200/90/4/3, umbrales neutros) sin CLI ni TOML;
  TOML sobrescribe defaults; CLI sobrescribe TOML; lista `invert-pages` de CLI
  vacía (omitida) conserva el valor TOML.
- Booleanos: TOML y CLI pueden activarlos. **Limitación documentada**: un
  flag de CLI en falso no puede desactivar un valor verdadero del TOML, porque
  el `bool` de Clap con default `false` no distingue “omitido” de “explícito
  en falso”. La corrección completa (presencia explícita en ambas direcciones)
  es la Fase 4.3; los tests fijan la semántica actual y la limitación queda
  anotada en el código.

### 2.3 Crear tests de integración — HECHO

`tests/conversion.rs` ejecuta el binario real sobre directorios temporales
únicos. Los fixtures NO se distribuyen: `tests/common/mod.rs::build_pdf`
genera PDFs mínimos válidos (estructura PDF 1.4 con xref y offsets correctos,
1-N páginas de 200x200 pt con un rectángulo) en tiempo de ejecución:
pequeños, reproducibles y redistribuibles.

Validado:

- conversión de un PDF de una página y de varias;
- nombres y orden de páginas (`page-001.jpg`… en orden) dentro del CBZ;
- el ZIP se abre (`zip::ZipArchive`) y cada entrada es un JPEG decodificable
  (`image::load_from_memory`);
- `--force` y destino ya existente (sin `--force` se omite con aviso y el CBZ
  no se toca; con `--force` se sobrescribe y vuelve a ser ZIP válido);
- PDF inválido (sin magic bytes) y PDF truncado (pasa magic bytes pero no
  parsea): exit 1, sin CBZ publicado, original preservado y errores.log;
  los reintentos se informan y `--max-retries 0` los desactiva;
- fallo parcial: el bueno se convierte íntegro, el malo aparece solo en
  errores.log, exit 1;
- política de datos: conservación por defecto, `--delete-pdf` elimina el
  original tras el éxito y `--keep-pdf` (obsoleto) es un no-op;
- colisiones de nombres (incluida colisión por mayúsculas/minúsculas) abortan
  el lote sin escribir nada;
- ausencia de PDFs: exit 0 con mensaje claro;
- DPI por archivo: `--dpi-config` cambia el tamaño de render real (~200 px a
  72 dpi frente a ~556 px por defecto); una entrada inválida se informa por
  stderr y la conversión continúa con el DPI por defecto.

Pendiente reconocido: un fixture de PDF protegido/cifrado no es reproducible
sin un generador de cifrado, así que la ruta “PDF protegido” no se prueba en
integración (la lógica de `DecryptionError` queda cubierta por revisión de
código, no por test).

### 2.4 Probar la interfaz CLI — HECHO

`tests/cli.rs` verifica el contrato del proceso:

- `--help` (exit 0, menciona las opciones principales y marca `--keep-pdf`
  como obsoleto) y `--version` (exit 0, coincide con `CARGO_PKG_VERSION`);
- códigos de salida: 0 en éxito, 1 en configuración inválida/contradictoria,
  fallo parcial o colisión, y no-cero en errores de parseo de Clap;
- argumentos inválidos (`--dpi no-es-numero`, flag inexistente) y valores
  efectivos fuera de rango (`--quality 0`, `--workers 0`,
  `--brightness=-200`, `--contrast=-1`, `--invert-threshold=1.5`);
- `--keep-pdf` + `--delete-pdf` → exit 1 con mensaje de configuración
  contradictoria;
- salida de resumen (`✅ N convertidos de M`, `Comprimido:`) y reporte
  `errores.log` en fallo parcial;
- opciones de configuración: TOML por defecto ausente tolerado, TOML inválido
  informado por stderr con continuación en defaults, y `--config` explícito
  aplicado (verificado vía DPI efectivo en el tamaño de imagen).

Estos tests de proceso destaparon un **bug real preexistente** (de la Fase 1):
el código de salida estaba **invertido**. El closure devolvía
`!errors.is_empty() || !walk_errors.is_empty()` (verdadero = *hubo problemas*)
en una variable llamada `success`, y el programa hacía `if !success { exit(1) }`;
el resultado era `exit(1)` en un lote limpio y `exit(0)` en un lote con
errores — lo contrario del contrato documentado en la propia Fase 1. Corregido
renombrando la variable a `had_errors` y usando `if had_errors { exit(1) }`.
Esto deja el contrato correcto (0 en éxito, no-cero ante errores de conversión
o de recorrido) que la Fase 6.1 formalizará aún más. Es exactamente el valor
de la Fase 2: un contrato verificable que catchesea regresiones.

### Criterios de aceptación

- [x] Las funciones críticas de imagen y configuración tienen tests.
- [x] Existe al menos un test de integración que abre el CBZ generado.
- [x] Los errores y códigos de salida tienen contrato verificable.
- [x] Los fixtures son pequeños, reproducibles y redistribuibles.

---

## Fase 3: separar responsabilidades en módulos

### 3.1 Introducir una biblioteca interna

Separar el código de aplicación en una biblioteca (`src/lib.rs`) y dejar
`src/main.rs` como adaptador pequeño de CLI:

```text
main -> parsear argumentos -> ejecutar aplicación -> mapear resultado a exit code
```

La biblioteca permitirá probar configuración, filtros y conversión sin
depender de la ejecución del binario.

**Estado: implementado.** Se creó `src/lib.rs` como raíz de la biblioteca
pública y `src/main.rs` quedó como adaptador fino de CLI que solo parsea
argumentos con Clap, llama a `cbzforge::run()` y mapea el resultado a un
código de salida mediante `cbzforge::exit_code()`.

### 3.2 Estructura inicial recomendada

Empezar con módulos de responsabilidades claras:

```text
src/
├── main.rs
├── lib.rs
├── cli.rs
├── config.rs
├── discovery.rs
├── image/
│   ├── mod.rs
│   └── filters.rs
├── conversion/
│   ├── mod.rs
│   ├── pdf.rs
│   ├── archive.rs
│   └── pipeline.rs
├── reporting.rs
└── error.rs
```

No es obligatorio crear un módulo por función. Agrupar por capacidades y
mantener los módulos privados mientras no exista una API pública que
justifique exportarlos.

**Estado: implementado.** Se creó exactamente la estructura recomendada:
`src/lib.rs`, `src/cli.rs`, `src/config.rs`, `src/discovery.rs`,
`src/image/mod.rs` + `src/image/filters.rs`, `src/conversion/mod.rs` +
`src/conversion/pdf.rs` + `src/conversion/archive.rs` +
`src/conversion/pipeline.rs`, `src/reporting.rs` y `src/error.rs`.

### 3.3 Separar responsabilidades concretas

- `cli.rs`: definición de Clap y conversión de argumentos a configuración.
  **Estado: implementado.** `Args` con clap::derive, `Default` para tests.
- `config.rs`: carga, fusión y validación de TOML y DPI por archivo.
  **Estado: implementado.** `Config`, `EffectiveSettings`, `load_config`,
  `parse_dpi_config`, `resolve_settings` (CLI > TOML > defaults),
  `validate_settings`.
- `discovery.rs`: validación de entrada y enumeración determinista de PDFs.
  **Estado: implementado.** `find_pdfs`, `validate_pdf_magic`,
  `detect_output_collisions`.
- `image/filters.rs`: filtros puros de RGB.
  **Estado: implementado.** `to_grayscale`, `adjust_brightness_contrast_gamma`,
  `binarize`, `average_luminance`, `meets_threshold`,
  `invert_colors_preserving_range`.
- `conversion/pdf.rs`: apertura e interpretación/renderizado Hayro.
  **Estado: implementado.** `render_pdf_to_images` (renderizado de páginas
  a JPEG en memoria, paralelo o secuencial).
- `conversion/archive.rs`: codificación y escritura CBZ.
  **Estado: implementado.** `write_cbz_atomic` (escritura atómica con
  temporal + rename), `temp_cbz_path`.
- `conversion/pipeline.rs`: coordinación por PDF, workers y reintentos.
  **Estado: implementado.** `pdf_to_cbz` con reintentos y borrado opcional
  del original tras éxito.
- `reporting.rs`: progreso, resumen y reporte de fallos.
  **Estado: implementado.** barras de progreso con indicatif, resumen por
  pantalla, reporte `errores.log`.
- `error.rs`: errores de dominio cuando ayuden a decidir recuperación o salida.
  **Estado: implementado.** `ErrorKind`, `AppError`, `Result<T>` tipado.

### 3.4 Evitar abstracciones prematuras

No añadir traits para cada servicio ni capas de inyección genéricas sin un caso
de prueba o segundo backend que lo requiera. Mantener el diseño simple y usar
interfaces solo para puntos donde faciliten pruebas o extensibilidad real.

**Estado: implementado.** No se añadieron traits ni capas de inyección
genéricas. Los módulos son privados dentro del crate y solo se expone lo
necesario mediante re-exports en `lib.rs`.

### Criterios de aceptación

- `main.rs` deja de contener lógica de filtros, ZIP y procesamiento por lotes.
  **Estado: cumplido.** `src/main.rs` solo tiene `Args::parse()`,
  `cbzforge::run()` y `cbzforge::exit_code()`.
- Los módulos se pueden probar individualmente.
  **Estado: cumplido.** 39 tests unitarios en `src/lib.rs` cubren
  configuración, filtros de imagen, colisiones y precedencia CLI/TOML.
- El comportamiento existente queda protegido por la suite de tests.
  **Estado: cumplido.** 22 tests de integración (10 en `tests/cli.rs`,
  12 en `tests/conversion.rs`) que ejecutan el binario real y verifican
  el comportamiento completo: ayuda, versión, argumentos inválidos,
  conversión single/multi-página, --force, PDFs inválidos, reintentos,
  --delete-pdf, --keep-pdf, colisiones, directorio vacío, DPI por archivo,
  configuración TOML inválida.
- No se introduce una API pública accidental.
  **Estado: cumplido.** Solo se re-exportan los elementos necesarios desde
  `lib.rs` (`Args`, `Config`, `EffectiveSettings`, funciones de
  descubrimiento, conversión, reporte y filtros).

---

## Fase 4: configuración efectiva, tipos y errores

> **Estado: IMPLEMENTADA.** Los cinco puntos se implementaron en
> `src/config.rs`, `src/cli.rs`, `src/error.rs`, `src/conversion/`,
> `src/discovery.rs` y `src/lib.rs`; los tests unitarios de `src/lib.rs` y
> los de proceso (`tests/cli.rs`, `tests/conversion.rs`) cubren la nueva
> semántica; el `readme.md` documenta la sintaxis y la semántica de
> reintentos.

### 4.1 Separar fuentes de configuración — HECHO

Las tres fuentes ya estaban separadas por tipos y quedan consolidadas y
completadas en `src/config.rs` y `src/cli.rs`:

- `cli::Args`: argumentos de CLI (cualquier campo puede estar ausente);
- `config::Config`: configuración parcial deserializada de `cbzforge.toml`,
  todos sus campos `Option`;
- `config::EffectiveSettings`: configuración final con valores ya resueltos
  por precedencia CLI > TOML > defaults.

Los parámetros que tienen default (`dpi`, `quality`, `workers`,
`max_retries`, `brightness`, `contrast`, `gamma`, `invert_threshold`) son
valores planos en la configuración final, sin `Option`. La única excepción
conservada es la binarización (`threshold`): su estado "desactivado" no
puede representarse con ningún valor de 0-255, de modo que `None` significa
"apagado" y queda documentado como tal.

Endurecimiento anunciado en 2.2: `Config` ahora usa `deny_unknown_fields`.
Las claves desconocidas del TOML ya no se ignoran en silencio: un typo
produce un error de parseo explícito (que, según la política vigente de
configuración ilegible, se informa por stderr y se continúa con los
defaults). El test `load_config_rejects_unknown_keys` fija el nuevo
comportamiento.

### 4.2 Modelar opciones relacionadas — HECHO

Las listas largas de parámetros se agruparon en structs con significado
(`src/config.rs`):

- `ImageFilters`: `grayscale`, `threshold`, `brightness`, `contrast`,
  `gamma`;
- `InversionSettings`: `enabled`, `pages` (HashSet 1-indexed, vacío = todas),
  `luminance_threshold`;
- `ConversionSettings`: `dpi`, `quality`, `filters`, `inversion`;
- `RuntimeSettings`: `workers`, `max_retries`, `force`, `delete_pdf`,
  `keep_pdf` (este último obsoleto/no-op, conservado solo para detectar
  contradicciones).

`EffectiveSettings` contiene `conversion` y `runtime`. Las funciones de alto
nivel reciben los structs en lugar de listas largas:

- `pdf_to_cbz`: de 18 parámetros a 6 (`pdf_path`, `output_dir`,
  `&ConversionSettings`, `&RuntimeSettings`, `dpi_override`, `progress`);
- `render_pdf_to_images`: de 13 parámetros a 4 (`pdf_path`,
  `&ConversionSettings`, `parallel`, `progress`);
- `render_page` recibe `&ConversionSettings` en lugar de 9 valores sueltos;
- `validate_settings`: de 8 valores posicionales a un único
  `&EffectiveSettings`.

El DPI por archivo (`--dpi-config`) sigue siendo un parámetro aparte de
`pdf_to_cbz` porque es una sobrescritura por PDF, no parte de la
configuración del lote.

Nota técnica: `hayro::render()` en la versión 0.10 es infalible (devuelve
`Pixmap` directamente, sin `Result`), así que la categoría "renderizado
fallido" de 4.4 no tiene punto de producción en la arquitectura actual: un
problema de renderizado se manifestaría como pánico, no como error
capturable. Las categorías implementadas cubren el resto de la lista.

### 4.3 Corregir la precedencia de booleanos — HECHO

Las cuatro opciones booleanas configurables desde TOML
(`keep-pdf`, `delete-pdf`, `invert`, `grayscale`) aceptan ahora presencia
explícita en ambos sentidos de la CLI, con flags nuevos aditivos (la
sintaxis anterior no cambia):

- `--no-keep-pdf`, `--no-delete-pdf`, `--no-invert`, `--no-grayscale`.

La resolución (`resolve_flag` en `config.rs`) aplica la precedencia completa:

```text
CLI explícito (--foo) > CLI explícito (--no-foo) > TOML > default
```

Combinar `--foo` con `--no-foo` es una configuración contradictoria y aborta
con error en lugar de elegir arbitrariamente; lo mismo ocurre con
`keep-pdf` + `delete-pdf` (ahora detectada también cuando `keep-pdf` viene
del TOML y `delete-pdf` de la CLI, y cancelable con `--no-keep-pdf`). La
chequería de contradicciones se movió de `run()` a `resolve_settings`, que
pasa a devolver `Result<EffectiveSettings>`.

Tests: `resolve_no_flags_override_toml_booleans`,
`resolve_contradictory_flags_are_errors` (unitarios) y
`contradictory_invert_and_no_invert_exit_one`,
`contradictory_grayscale_and_no_grayscale_exit_one` (de proceso), más los
tests de integración que verifican el efecto real en los píxeles del CBZ
(`toml_invert_can_be_disabled_with_no_invert`,
`toml_grayscale_can_be_disabled_with_no_grayscale`,
`toml_delete_pdf_can_be_disabled_with_no_delete_pdf`).

### 4.4 Diferenciar errores recuperables y fatales — HECHO

`src/error.rs` existía como esqueleto sin usar (código muerto desde la
Fase 3); ahora es el sistema de errores real del programa. `ErrorKind`
amplía las categorías anteriores (`Encoding` añadida) y cada fallo se
clasifica en el punto donde se toma la decisión:

- `Config`: configuración inválida o contradictoria (CLI/TOML);
- `Pdf`: PDF inválido/dañado, protegido o con cifrado no soportado
  (`LoadPdfError::Decryption` se detecta por match directo y se reporta con
  el motivo concreto);
- `Encoding`: fallo al codificar una página como JPEG;
- `Archive`: fallo al escribir el CBZ (ZIP) o al publicarlo con rename;
- `Io`: errores de lectura/escritura/eliminación/renombrado de archivos;
- `Collision`: colisión de nombres de salida;
- `Transient`: marcador explícito de error reintentable.

`AppError` conserva el contexto legible (`Display`) y la cadena subyacente
en `source: Option<anyhow::Error>`; `anyhow` sigue usándose como portador de
contexto en los límites. `AppError::full_message()` reconstruye la cadena
completa (contexto + cada causa encadenada) y es lo que ahora se escribe en
stderr y en `errores.log`: el reporte ya no descarta la cadena (antes se
perdía con `to_string()`).

Los módulos `discovery`, `conversion::pdf`, `conversion::archive` y
`conversion::pipeline` devuelven `crate::error::Result<T>` (AppError) en
lugar de `anyhow::Result`; `run()` mantiene `anyhow::Result<i32>` como
frontera del proceso y `exit_code()` sigue mapeando errores inesperados a
código 2. Los códigos de salida por categoría (`ErrorKind::exit_code`)
siguen siendo todos 1: su diferenciación fina corresponde a la Fase 6.1.

### 4.5 Reintentar solo fallos recuperables — HECHO

El bucle de reintentos de `pdf_to_cbz` se sustituyó por `retry_operation`
(`src/conversion/pipeline.rs`), con la política explícita:

- **total de intentos sin ambigüedad**: `max_retries + 1`
  (`--max-retries` es reintentos, no intentos);
- **solo se reintentan errores recuperables** (`ErrorKind::is_retryable`):
  `Io` (estado transitorio del sistema de archivos: archivos en uso,
  montajes de red, bloqueos) y `Transient`. No se repiten los deterministas
  `Config`, `Pdf`, `Encoding`, `Archive` ni `Collision`;
- **backoff acotado**: 50 ms por intento con tope de 200 ms
  (`retry_backoff`);
- **informe por reintento**: `on_retry(intento_actual, total, error)`
  informa el intento actual, el total y el error concreto (antes no se
  mostraba la causa);
- **preservación del error final**: si todos los intentos fallan se
  devuelve intacto el último error, con su cadena completa hasta el
  reporte.

Además se corrigió un fallo de diseño del bucle anterior: la eliminación del
original (`--delete-pdf`) ahora ocurre **fuera** del bucle de reintentos,
después de publicar el CBZ final. Antes, un fallo al eliminar reintentaba la
conversión completa, que choca con el propio CBZ ya publicado ("ya existe")
y terminaba silenciando el error; ahora el fallo de borrado se reporta como
error permanente con el CBZ ya publicado.

**Cambio de comportamiento documentado**: un PDF que pasa los magic bytes
pero no parsea (dañado/truncado) ya **no** se reintenta: es un error
permanente determinista. El test de integración se actualizó en consecuencia
(`truncated_pdf_fails_without_retrying_permanent_error`, que verifica que no
hay mensajes de reintento ni con `--max-retries 3`). El mecanismo de
reintentos queda cubierto por tests unitarios de `retry_operation` con
fallos transitorios sintéticos (éxito tras reintentos, agotamiento con
preservación del error final, `max_retries = 0` de intento único y no
reintento de errores permanentes).

### Criterios de aceptación

- [x] Existe una sola configuración efectiva validada antes del trabajo:
      `EffectiveSettings` se resuelve una vez (`resolve_settings`) y se
      valida (`validate_settings(&EffectiveSettings)`) antes de crear
      directorios o procesar archivos.
- [x] La precedencia y los booleanos están cubiertos por tests: unitarios
      (`resolve_*`, incluida la negación explícita y las contradicciones) y
      de proceso (`--no-*`, contradicciones, efecto verificado en píxeles
      del CBZ generado).
- [x] Las funciones de alto nivel reciben structs con significado:
      `pdf_to_cbz`, `render_pdf_to_images`, `render_page` y
      `validate_settings` reciben `&ConversionSettings` /
      `&RuntimeSettings` / `&EffectiveSettings`.
- [x] Los reintentos no repiten errores permanentes: clasificación por
      `ErrorKind::is_retryable`, tests unitarios de la política y test de
      integración que confirma que un PDF dañado no se reintenta.

---

## Fase 5: memoria, streaming y paralelismo

### 5.1 Medir antes de cambiar — HECHO

Crear benchmarks o pruebas de rendimiento para escenarios representativos:

- PDF pequeño con pocas páginas;
- PDF grande con muchas páginas;
- páginas de alta resolución;
- lote de muchos PDFs pequeños.

Registrar tiempo y memoria máxima aproximada. No asumir que más threads siempre
mejoran el rendimiento.

### 5.2 Limitar memoria del lote — HECHO

La implementación revisada acumula los JPEG de todas las páginas antes de
escribir el archivo. Para documentos grandes, evaluar una tubería con
backpressure:

1. renderizar páginas concurrentemente;
2. codificar JPEG;
3. entregar resultados a una cola acotada;
4. escribir entradas al ZIP desde un único escritor;
5. preservar el orden de páginas aunque se completen fuera de orden.

La cola debe tener un límite configurable o derivado del número de workers para
evitar retener el documento entero en memoria.

### 5.3 Elegir una estrategia de paralelismo — HECHO

El programa procesa PDFs en paralelo y también puede paralelizar páginas. Esto
puede producir sobre-suscripción o consumo excesivo de memoria.

Medir y decidir entre:

- paralelismo por PDF para lotes;
- paralelismo por página para un PDF grande;
- presupuesto global de threads compartido entre ambas granularidades.

Documentar el efecto de `--workers`. Evitar crear pools redundantes por PDF.

### 5.4 Evaluar reutilización de Hayro — HECHO

Investigar si `RenderCache` y los settings se pueden compartir de forma segura
y eficiente entre páginas o documentos. Mantener cachés con alcance por PDF
salvo que la API de Hayro garantice seguridad y beneficios al compartirlos.
No compartir estado por optimización especulativa.

### 5.5 Mantener JPEG como formato actual — HECHO

La salida actual es JPEG y CBZ es un ZIP de imágenes. No reemplazar JPEG por
WebP/PNG ni comprimir imágenes ya comprimidas dentro del ZIP sin una medición y
una decisión de compatibilidad con lectores.

### Criterios de aceptación

- Orden y nombres de páginas se conservan.
- La memoria máxima no crece linealmente con todas las páginas pendientes.
- Los errores del renderizado y del escritor llegan al resultado del PDF.
- Benchmarks muestran el efecto de la nueva estrategia.

### Notas de implementación de la fase 5

- **5.2** — `src/conversion/stream.rs`: las páginas se renderizan en un pool
  compartido y se entregan a un único escritor (el hilo del PDF) a través de
  una cola `mpsc` con reordenación. El límite lo pone una ventana deslizante
  (`PageWindow`, condvar): la página *i* solo se renderiza cuando caben
  `min(2 × workers, 32)` páginas a partir de las ya escritas, así la memoria
  queda acotada sin depender del total de páginas. El consumidor drena la cola
  y aborta la ventana ante el primer error para no dejar productores colgados.
- **5.3** — Estrategia elegida: presupuesto global de threads compartido.
  Dos pools explícitos de `--workers` hilos (coordinación de PDFs y
  renderizado de páginas) en vez del pool global de Rayon; no se crean pools
  por PDF. Con un PDF grande todo el presupuesto va a sus páginas; con lotes,
  el renderizado se reparte. Efecto de `--workers` documentado en el readme.
- **5.4** — `RenderCache<'a>` de Hayro 0.10 contiene `Rc<RefCell<_>>`: **no
  es `Send` ni `Sync`**, así que no puede compartirse entre hilos ni entre
  documentos. Se mantiene alcance por PDF en modo serie (su uso previsto) y
  por página en modo paralelo. Los settings (`InterpreterSettings`,
  `RenderSettings`, `PixmapSettings`) sí son compartibles y se crean una vez
  por PDF. No se comparte estado por optimización especulativa.
- **5.1** — Arnés en `tests/performance.rs` (cuatro escenarios representativos,
  `cargo test --release --test performance -- --ignored --nocapture`); cada
  ejecución añade un bloque a `perf.log` con tiempo, throughput,
  `peak_pipeline_bytes` (bytes de JPEG en vuelo) y RSS cuando el SO lo expone.
- **5.5** — La salida sigue siendo JPEG con compresión ZIP `Deflated`.

---

## Fase 6: robustecer la CLI y la experiencia operativa

### 6.1 Establecer códigos de salida

Definir y documentar resultados diferenciados:

- `0`: lote completado según la política, sin errores;
- código no cero para errores parciales o fatales;
- código distinto, si se desea, para argumentos/configuración inválidos.

No devolver éxito cuando algunos PDFs fallaron sin dejar una señal procesable
por scripts y CI.

### 6.2 Clarificar resultados por archivo

Representar el resultado como estados explícitos, por ejemplo:

- convertido;
- omitido porque el CBZ ya existe;
- omitido porque no produjo páginas;
- fallido.

El resumen final debe contar cada estado y los errores, sin depender de
analizar el texto de consola.

### 6.3 Adoptar logging estructurado

Evaluar `tracing` y `tracing-subscriber` para registrar:

- inicio/fin del lote;
- archivo actual y duración;
- número de páginas;
- reintentos;
- causa detallada de fallos.

Mantener el progreso interactivo separado del logging. Añadir nivel de
verbosidad y modo no interactivo si existe un caso de uso para automatización.

La documentación debe describir las capacidades reales: no llamar “logging”
estructurado a mensajes de `println!`.

### 6.4 Hacer la salida de consola consistente

- Centralizar mensajes y resumen.
- Evitar que mensajes concurrentes se intercalen.
- Mantener errores en stderr y resultados normales en stdout.
- Hacer que la salida de progreso sea opcional o se desactive en CI/pipes.

### Criterios de aceptación

- Código de salida representa correctamente éxito parcial y total.
- Resumen final cuenta conversión, omisiones y errores.
- Se puede usar la herramienta en scripts sin interpretar emojis ni barras.

---

## Fase 7: documentación y calidad de proyecto

### 7.1 Mantener README y propuestas sincronizados

Actualizar el README para reflejar exactamente:

- comportamiento de borrado del PDF;
- filtros y orden de aplicación;
- precedencia de configuración;
- extensiones admitidas;
- códigos de salida;
- estrategia de paralelismo;
- instalación desde Cargo y binarios oficiales.

Marcar en `PROPUESTAS_MEJORAS.md` las funciones ya implementadas y dejar allí
solo el backlog vigente, o convertirlo en una referencia histórica si el
roadmap integral pasa a ser la fuente del plan.

### 7.2 Completar metadatos y licencia

Revisar `Cargo.toml` para incluir descripción, repositorio, licencia, README,
palabras clave y categorías apropiadas. Añadir el archivo de licencia completo
si todavía no existe.

Declarar `rust-version` únicamente cuando se haya confirmado la versión mínima
que realmente soporta el proyecto y sus dependencias.

### 7.3 Añadir automatización de calidad

Crear CI que ejecute, como mínimo:

- formato (`cargo fmt --check`);
- lint (`cargo clippy` con el nivel de warnings acordado);
- tests unitarios e integración;
- validación de fixtures y CLI.

Añadir análisis de dependencias (`cargo audit` o `cargo deny`) después de
definir cómo se gestionarán avisos y excepciones. Mantener el CI rápido y
reproducible.

### 7.4 Revisar perfiles de distribución

Evaluar configuración de release (`strip`, LTO, optimización) mediante tamaño
y tiempo de compilación medidos. No activar opciones por costumbre si no
aportan valor.

### Criterios de aceptación

- README y ayuda CLI no se contradicen.
- CI valida formato, lint y tests.
- Licencia y metadatos del paquete son correctos.
- Las propuestas antiguas distinguen implementado de pendiente.

---

## Fase 8: empaquetado y distribución

### 8.1 Preparación de releases

- Definir versión SemVer y etiquetas Git `vX.Y.Z`.
- Mantener versión de Cargo y etiqueta sincronizadas.
- Añadir política de changelog/notas de release.
- Definir nombres estables por versión, sistema y arquitectura.
- Publicar checksums SHA-256 para todos los artefactos.

### 8.2 Binarios Linux `musl`

- Comprobar compatibilidad de dependencias con `x86_64-unknown-linux-musl`.
- Configurar toolchain y target en CI.
- Compilar con lockfile.
- Confirmar que no hay dependencias dinámicas.
- Probar en una imagen Linux mínima, incluyendo `--help`, `--version` y una
  conversión real.
- Empaquetar binario, licencia y documentación.
- Añadir `aarch64` solo después de disponer de runner/toolchain y pruebas.

No describir los binarios Windows/macOS como `musl`; usar targets nativos para
esas plataformas.

### 8.3 Binarios Windows y macOS

Producir artefactos para las arquitecturas con soporte de CI y demanda
confirmada. Probar cada binario en su sistema destino y empaquetar en ZIP para
Windows y formato apropiado para macOS/Linux.

### 8.4 Workflow de releases

Crear workflow de GitHub Actions activado por tags que:

1. valide coincidencia de tag y versión;
2. ejecute CI;
3. compile cada target;
4. empaquete y pruebe los binarios;
5. genere checksums y manifiesto;
6. publique una release en borrador;
7. requiera revisión antes de hacerla pública.

Usar permisos mínimos y acciones fijadas por SHA.

### 8.5 Instalador oficial

Crear `install.sh` para Linux/macOS cuando existan artefactos oficiales:

- detección explícita de OS y arquitectura;
- selección de versión y prefijo;
- descarga a temporal;
- verificación de checksum antes de extraer;
- instalación atómica e idempotente;
- no modificar el perfil de shell sin consentimiento;
- instrucciones de `PATH`;
- desinstalación limitada al ejecutable instalado.

No utilizar `curl | sh` ni ejecutar scripts descargados sin verificación.

### 8.6 Gestores de paquetes

Implementar en este orden, una vez estable el formato de release:

1. Homebrew tap para macOS y, si se valida, Linuxbrew.
2. `cbzforge-bin` para AUR con `PKGBUILD`, `.SRCINFO`, checksums y prueba en
   Arch Linux.
3. Evaluar crates.io para compilación desde fuentes.
4. Evaluar Scoop y WinGet para Windows según demanda.

Automatizar actualización de fórmulas/manifests después de validar primero el
proceso manual.

### 8.7 Firmas y cadena de suministro

Primero publicar checksums reproducibles. Después evaluar Sigstore/GPG,
attestations de GitHub y notarización macOS, con un proceso documentado de
rotación y verificación. No afirmar que los binarios están firmados hasta que
la verificación forme parte del release.

### Criterios de aceptación

- Releases versionadas con binarios probados por plataforma.
- Checksum disponible y verificado por instalador/gestores.
- Instalación documentada, reproducible y reversible.
- El release no se publica si falla una plataforma requerida.

---

## Fase 9: ampliaciones funcionales opcionales

Estas propuestas no son necesarias para completar la conversión PDF a CBZ y
deben priorizarse según demanda real:

### 9.1 Formatos de salida alternativos

Antes de añadir salida como carpeta de imágenes o PDF re-encodeado:

- definir usuarios y casos de uso;
- separar el modelo de salida de la conversión PDF;
- diseñar CLI sin ambigüedad;
- definir pruebas y compatibilidad;
- no duplicar el pipeline si solo cambia el empaquetador.

### 9.2 Metadatos de cómic

Investigar metadatos soportados por lectores objetivo (por ejemplo, ComicInfo
XML) y definir campos, validación, precedencia y preservación antes de añadir
metadatos al CBZ.

### 9.3 Publicación Cargo

Publicar en crates.io solo tras verificar nombre disponible, licencia,
metadatos, documentación y política de versiones. Diferenciar claramente
“instalar desde fuente con Cargo” de “descargar binario”.

### Criterios de aceptación

- Cada ampliación tiene caso de uso, contrato CLI y tests antes de implementarse.
- No se introduce soporte de formato sin verificar compatibilidad con lectores
  objetivo.

---

## Estructura objetivo posible

La siguiente estructura es un destino evolutivo, no una tarea que deba
crearse completa desde el primer cambio:

```text
src/
├── main.rs
├── lib.rs
├── cli.rs
├── config.rs
├── discovery.rs
├── error.rs
├── reporting.rs
├── image/
│   ├── mod.rs
│   └── filters.rs
└── conversion/
    ├── mod.rs
    ├── pdf.rs
    ├── archive.rs
    └── pipeline.rs

tests/
├── cli.rs
├── conversion.rs
└── fixtures/

.github/
└── workflows/
    ├── ci.yml
    └── release.yml

scripts/
├── package-release.*
└── smoke-test.*
```

Los scripts pueden ser específicos por sistema si la automatización queda más
clara que un script multiplataforma complejo.

## Secuencia sugerida de entregas

### Entrega A: base confiable

1. Confirmar política de conservación/eliminación del PDF.
2. Validar configuración y argumentos.
3. Detectar errores de recorrido y colisiones.
4. Escribir CBZ temporal y publicar atómicamente.
5. Añadir tests de filtros, configuración y ZIP.

### Entrega B: diseño mantenible

1. Crear biblioteca interna.
2. Extraer filtros, configuración y discovery.
3. Crear tipos de configuración efectiva y resultado por PDF.
4. Extraer renderizado, archivo y orquestación.
5. Añadir tests de integración y CLI.

### Entrega C: robustez operativa

1. Clasificar errores.
2. Reintentar solo errores recuperables.
3. Establecer exit codes.
4. Añadir logging estructurado si el uso lo justifica.
5. Actualizar README y CI.

### Entrega D: rendimiento

1. Crear benchmark y caso de PDF grande.
2. Medir paralelismo actual.
3. Diseñar cola acotada/streaming.
4. Implementar si la medición confirma presión significativa de memoria.
5. Repetir benchmarks y validar orden y archivos.

### Entrega E: distribución

1. Completar metadatos y licencia.
2. Validar `musl`.
3. Crear artefactos y checksums.
4. Automatizar releases.
5. Crear instalador.
6. Publicar Homebrew y AUR.
7. Evaluar Cargo, Scoop y WinGet.

## Checklist global de terminado

- [x] Se conserva el original ante cualquier fallo de conversión o escritura. (Fase 1)
- [x] No se publican archivos CBZ parciales. (Fase 1)
- [x] Colisiones y errores de filesystem son explícitos. (Fase 1)
- [x] La configuración efectiva se valida antes de procesar. (Fase 1)
- [x] La precedencia CLI/TOML/default está probada, incluida la
      sobrescritura bidireccional de booleanos (`--no-*`). (Fase 2.2; Fase 4.3)
- [x] Los errores son tipados y los reintentos solo repiten fallos
      recuperables; la cadena de errores se conserva en el reporte.
      (Fase 4.4-4.5)
- [x] Los filtros principales tienen tests de casos límite. (Fase 2.1)
- [x] La integración verifica el contenido de un CBZ real. (Fase 2.3)
- [ ] La CLI comunica estados y errores mediante exit codes.
- [ ] La memoria y el paralelismo se han medido antes de optimizar.
- [ ] README, ayuda y configuración describen el mismo comportamiento.
- [ ] CI ejecuta formato, lint y pruebas.
- [ ] Los releases tienen artefactos y checksums por target.
- [ ] El instalador verifica los artefactos y permite desinstalación.
- [ ] Los gestores de paquetes se actualizan desde releases verificables.
