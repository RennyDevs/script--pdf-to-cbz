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

### 2.1 Crear una base de tests unitarios

Extraer o probar las funciones puras de imagen con muestras pequeñas y
deterministas:

- conversión a escala de grises;
- ajuste brillo/contraste/gamma;
- binarización en valores justo debajo, iguales y encima del umbral;
- luminancia media y decisión del umbral de inversión;
- inversión por canal, incluyendo canales uniformes;
- comportamiento con buffer vacío o dimensiones inválidas, según el contrato.

Los tests deben comprobar resultados y bordes, no solo repetir constantes de
implementación.

### 2.2 Probar configuración y precedencia

Cubrir:

- TOML válido, vacío e inválido;
- valores por defecto;
- precedencia CLI sobre TOML y TOML sobre defaults;
- booleanos que puedan sobrescribirse explícitamente en ambas direcciones;
- configuración DPI por archivo, líneas comentadas y entradas inválidas;
- política para un archivo de configuración por defecto ausente frente a uno
  explícitamente solicitado que no existe.

### 2.3 Crear tests de integración

Incluir fixtures PDF pequeños y con licencia compatible, o generarlos durante
los tests si es fiable. Validar:

- conversión de un PDF de una y varias páginas;
- nombres y orden de páginas dentro del CBZ;
- que el ZIP se pueda abrir y contenga imágenes válidas;
- `--force` y destino ya existente;
- archivo PDF vacío, inválido y protegido, si el fixture es reproducible;
- fallo parcial y preservación del original;
- `--keep-pdf` o la nueva política equivalente;
- colisiones de nombres;
- reporte de errores.

Evitar fixtures grandes o documentos con derechos de autor no autorizados.

### 2.4 Probar la interfaz CLI

Usar tests de proceso para verificar:

- `--help` y `--version`;
- códigos de salida;
- argumentos inválidos;
- salida de resumen;
- fallo parcial del lote;
- ausencia de PDFs;
- opciones de configuración.

### Criterios de aceptación

- Las funciones críticas de imagen y configuración tienen tests.
- Existe al menos un test de integración que abre el CBZ generado.
- Los errores y códigos de salida tienen contrato verificable.
- Los fixtures son pequeños, reproducibles y redistribuibles.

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

### 3.3 Separar responsabilidades concretas

- `cli.rs`: definición de Clap y conversión de argumentos a configuración.
- `config.rs`: carga, fusión y validación de TOML y DPI por archivo.
- `discovery.rs`: validación de entrada y enumeración determinista de PDFs.
- `image/filters.rs`: filtros puros de RGB.
- `conversion/pdf.rs`: apertura e interpretación/renderizado Hayro.
- `conversion/archive.rs`: codificación y escritura CBZ.
- `conversion/pipeline.rs`: coordinación por PDF, workers y reintentos.
- `reporting.rs`: progreso, resumen y reporte de fallos.
- `error.rs`: errores de dominio cuando ayuden a decidir recuperación o salida.

### 3.4 Evitar abstracciones prematuras

No añadir traits para cada servicio ni capas de inyección genéricas sin un caso
de prueba o segundo backend que lo requiera. Mantener el diseño simple y usar
interfaces solo para puntos donde faciliten pruebas o extensibilidad real.

### Criterios de aceptación

- `main.rs` deja de contener lógica de filtros, ZIP y procesamiento por lotes.
- Los módulos se pueden probar individualmente.
- El comportamiento existente queda protegido por la suite de tests.
- No se introduce una API pública accidental.

---

## Fase 4: configuración efectiva, tipos y errores

### 4.1 Separar fuentes de configuración

Usar tipos distintos para:

- argumentos CLI (`CliArgs`);
- configuración parcial deserializada (`ConfigFile`);
- configuración final (`Settings`).

La configuración final debe contener valores resueltos, sin `Option` para
parámetros que ya tienen defaults.

### 4.2 Modelar opciones relacionadas

Agrupar opciones para evitar funciones con largas listas de parámetros:

```rust
struct ConversionSettings {
    dpi: u32,
    quality: u8,
    filters: ImageFilters,
    inversion: InversionSettings,
}

struct RuntimeSettings {
    workers: usize,
    max_retries: usize,
    force: bool,
    keep_pdf: bool,
}
```

Usar los nombres y visibilidad definitivos que mejor encajen con el código;
esto ilustra el principio, no impone una API.

### 4.3 Corregir la precedencia de booleanos

Un `bool` de Clap con default `false` no permite distinguir “omitido” de
“seleccionado como false”. Para opciones configurables desde TOML, adoptar
presencia explícita, por ejemplo `Option<bool>` o una acción de CLI que permita
`--foo` y `--no-foo`.

Así la precedencia puede ser realmente:

```text
CLI explícito > TOML > default
```

No alterar silenciosamente flags actuales; documentar aliases o transición si
se cambia la sintaxis.

### 4.4 Diferenciar errores recuperables y fatales

Introducir errores tipados donde el programa toma decisiones distintas:

- PDF inválido;
- PDF protegido/no soportado;
- error de lectura;
- renderizado fallido;
- error de codificación;
- error de ZIP;
- error al eliminar o renombrar;
- configuración inválida.

`anyhow` puede seguir usándose para añadir contexto en los límites de la
aplicación. No descartar la cadena de errores al generar el reporte.

### 4.5 Reintentar solo fallos recuperables

Clasificar qué errores se pueden reintentar. No repetir errores deterministas
como configuración inválida, archivo no PDF o cifrado no soportado.

Para errores transitorios:

- definir número total de intentos sin ambigüedad;
- aplicar backoff acotado si la causa lo justifica;
- informar intento actual y error;
- preservar el error final completo.

### Criterios de aceptación

- Existe una sola configuración efectiva validada antes del trabajo.
- La precedencia y los booleanos están cubiertos por tests.
- Las funciones de alto nivel reciben structs con significado.
- Los reintentos no repiten errores permanentes.

---

## Fase 5: memoria, streaming y paralelismo

### 5.1 Medir antes de cambiar

Crear benchmarks o pruebas de rendimiento para escenarios representativos:

- PDF pequeño con pocas páginas;
- PDF grande con muchas páginas;
- páginas de alta resolución;
- lote de muchos PDFs pequeños.

Registrar tiempo y memoria máxima aproximada. No asumir que más threads siempre
mejoran el rendimiento.

### 5.2 Limitar memoria del lote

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

### 5.3 Elegir una estrategia de paralelismo

El programa procesa PDFs en paralelo y también puede paralelizar páginas. Esto
puede producir sobre-suscripción o consumo excesivo de memoria.

Medir y decidir entre:

- paralelismo por PDF para lotes;
- paralelismo por página para un PDF grande;
- presupuesto global de threads compartido entre ambas granularidades.

Documentar el efecto de `--workers`. Evitar crear pools redundantes por PDF.

### 5.4 Evaluar reutilización de Hayro

Investigar si `RenderCache` y los settings se pueden compartir de forma segura
y eficiente entre páginas o documentos. Mantener cachés con alcance por PDF
salvo que la API de Hayro garantice seguridad y beneficios al compartirlos.
No compartir estado por optimización especulativa.

### 5.5 Mantener JPEG como formato actual

La salida actual es JPEG y CBZ es un ZIP de imágenes. No reemplazar JPEG por
WebP/PNG ni comprimir imágenes ya comprimidas dentro del ZIP sin una medición y
una decisión de compatibilidad con lectores.

### Criterios de aceptación

- Orden y nombres de páginas se conservan.
- La memoria máxima no crece linealmente con todas las páginas pendientes.
- Los errores del renderizado y del escritor llegan al resultado del PDF.
- Benchmarks muestran el efecto de la nueva estrategia.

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
- [ ] La precedencia CLI/TOML/default está probada.
- [ ] Los filtros principales tienen tests de casos límite.
- [ ] La integración verifica el contenido de un CBZ real.
- [ ] La CLI comunica estados y errores mediante exit codes.
- [ ] La memoria y el paralelismo se han medido antes de optimizar.
- [ ] README, ayuda y configuración describen el mismo comportamiento.
- [ ] CI ejecuta formato, lint y pruebas.
- [ ] Los releases tienen artefactos y checksums por target.
- [ ] El instalador verifica los artefactos y permite desinstalación.
- [ ] Los gestores de paquetes se actualizan desde releases verificables.
